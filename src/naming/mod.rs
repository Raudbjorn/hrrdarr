//! Native `config/naming` API: domain-scoped naming singletons plus a live preview
//! endpoint. Persists to the `naming_settings` table (migration 0029).
pub(crate) mod destination;
pub(crate) mod media;
pub mod movie_preview;
pub mod plan;
pub mod render;
use crate::db::Database;
use axum::{
    Json, Router,
    extract::{
        DefaultBodyLimit, Query, State,
        rejection::{JsonRejection, QueryRejection},
    },
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use libsql::{Connection, params};
use render::{RenderConfig, RenderFacts, TemplateField};
use serde::{Deserialize, Serialize};
use std::{borrow::Cow, sync::Arc};
use uuid::Uuid;

const MAX_TITLE_BYTES: usize = 1024;

#[derive(Debug)]
pub(crate) struct Error {
    status: StatusCode,
    code: &'static str,
    message: Cow<'static, str>,
}
type Result<T> = std::result::Result<T, Error>;
impl Error {
    fn bad(code: &'static str, message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code,
            message: message.into(),
        }
    }
    fn internal(code: &'static str, message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            code,
            message: message.into(),
        }
    }
}
fn bad(message: &'static str) -> Error {
    Error::bad("invalid_naming_config", message)
}
fn conflict() -> Error {
    Error {
        status: StatusCode::CONFLICT,
        code: "naming_revision_conflict",
        message: Cow::Borrowed("Naming settings revision conflicts with the stored value"),
    }
}
fn corrupt() -> Error {
    Error::internal(
        "invalid_stored_naming_settings",
        "Stored naming settings are invalid",
    )
}
impl From<libsql::Error> for Error {
    fn from(error: libsql::Error) -> Self {
        eprintln!(
            "{}",
            serde_json::json!({"level":"ERROR","event":"naming_database_error","correlation_id":Uuid::new_v4(),"error_class":format!("{:?}",std::mem::discriminant(&error))})
        );
        Error::internal(
            "naming_database_error",
            "Naming settings operation failed; no partial write committed",
        )
    }
}
#[derive(Debug, Serialize, ts_rs::TS)]
struct NamingErrorDetail {
    code: &'static str,
    message: String,
}
#[derive(Debug, Serialize, ts_rs::TS)]
pub struct NamingErrorEnvelope {
    error: NamingErrorDetail,
}
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(NamingErrorEnvelope {
                error: NamingErrorDetail {
                    code: self.code,
                    message: self.message.into_owned(),
                },
            }),
        )
            .into_response()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum ColonReplacement {
    Delete,
    Dash,
    SpaceDash,
    SpaceDashSpace,
    Smart,
    Custom,
}
fn colon_from_db(value: &str) -> Result<ColonReplacement> {
    Ok(match value {
        "delete" => ColonReplacement::Delete,
        "dash" => ColonReplacement::Dash,
        "space_dash" => ColonReplacement::SpaceDash,
        "space_dash_space" => ColonReplacement::SpaceDashSpace,
        "smart" => ColonReplacement::Smart,
        "custom" => ColonReplacement::Custom,
        _ => return Err(corrupt()),
    })
}
fn colon_to_db(value: ColonReplacement) -> &'static str {
    match value {
        ColonReplacement::Delete => "delete",
        ColonReplacement::Dash => "dash",
        ColonReplacement::SpaceDash => "space_dash",
        ColonReplacement::SpaceDashSpace => "space_dash_space",
        ColonReplacement::Smart => "smart",
        ColonReplacement::Custom => "custom",
    }
}
fn colon_policy(value: ColonReplacement, custom: Option<&str>) -> render::ColonPolicy<'_> {
    match value {
        ColonReplacement::Delete => render::ColonPolicy::Delete,
        ColonReplacement::Dash => render::ColonPolicy::Dash,
        ColonReplacement::SpaceDash => render::ColonPolicy::SpaceDash,
        ColonReplacement::SpaceDashSpace => render::ColonPolicy::SpaceDashSpace,
        ColonReplacement::Smart => render::ColonPolicy::Smart,
        ColonReplacement::Custom => render::ColonPolicy::Custom(custom.unwrap_or("")),
    }
}
/// `custom_colon_replacement` present iff `colon_replacement=custom`; when present it
/// must itself be safe to splice into a path component (short, no separators/control
/// characters, and not a literal colon, which would defeat the point of replacing one).
fn validate_common(colon: ColonReplacement, custom: Option<&str>) -> Result<()> {
    match (colon, custom) {
        (ColonReplacement::Custom, None) => Err(bad(
            "custom_colon_replacement is required when colon_replacement is custom",
        )),
        (ColonReplacement::Custom, Some(text)) => {
            if text.is_empty()
                || text.len() > 16
                || text
                    .chars()
                    .any(|c| c.is_control() || matches!(c, '/' | '\\' | ':'))
            {
                return Err(bad(
                    "custom_colon_replacement must be 1 to 16 bytes without control characters, '/', '\\', or ':'",
                ));
            }
            Ok(())
        }
        (_, Some(_)) => Err(bad(
            "custom_colon_replacement is only valid when colon_replacement is custom",
        )),
        (_, None) => Ok(()),
    }
}
fn validate_multi_episode_style(value: Option<i64>) -> Result<()> {
    if value.is_some_and(|v| !(0..=5).contains(&v)) {
        return Err(bad("multi_episode_style must be 0 to 5"));
    }
    Ok(())
}
fn template_error(field: TemplateField, error: render::TemplateError) -> Error {
    use render::TemplateError as E;
    let name = field.label();
    match error {
        E::Empty => Error::bad(
            "invalid_naming_template",
            format!("{name} must not be an empty string; use null to unset"),
        ),
        E::TooLong => Error::bad(
            "invalid_naming_template",
            format!("{name} exceeds the maximum template length"),
        ),
        E::UnbalancedBraces => Error::bad(
            "invalid_naming_template",
            format!("{name} has unbalanced {{}} braces"),
        ),
        E::UnknownToken(token) => Error::bad(
            "unknown_naming_token",
            format!(
                "{name} contains unknown token {token}. It accepts {}",
                field
                    .supported_tokens()
                    .map(|t| format!("{{{t}}}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        ),
        E::WrongDomain(token) => Error::bad(
            "cross_domain_naming_token",
            format!("{name} contains token {token} from another media domain"),
        ),
        E::NotAllowedInField(token) => Error::bad(
            "naming_token_not_allowed_in_field",
            format!("{name} does not allow token {token}"),
        ),
        E::InvalidPadding(token) => Error::bad(
            "invalid_naming_template",
            format!("{name} has an invalid zero-padding count in {token}; use 1 to 4 zeros"),
        ),
        E::NestedBraces => Error::bad(
            "invalid_naming_template",
            format!(
                "{name} has braces inside braces; they must hold one token, such as {{imdb-{{ImdbId}}}}"
            ),
        ),
        E::InvalidLength(token) => Error::bad(
            "invalid_naming_template",
            format!(
                "{name} has an invalid length in {token}; use {} to {}",
                render::MIN_SHORTENED_BYTES,
                render::MAX_COMPONENT_BYTES
            ),
        ),
        E::InvalidLanguages(token) => Error::bad(
            "invalid_naming_template",
            format!(
                "{name} has an invalid language filter in {token}; use codes such as EN+DE, -DE or EN+"
            ),
        ),
        E::PathSeparatorInFilename => Error::bad(
            "invalid_naming_template",
            format!("{name} is a filename format and must not contain '/'"),
        ),
        E::EmptyPathComponent => Error::bad(
            "invalid_naming_template",
            format!("{name} produces an empty path component"),
        ),
        E::IllegalLiteralCharacter => Error::bad(
            "invalid_naming_template",
            format!("{name} literal text contains a control character"),
        ),
    }
}
fn validate_template(field: TemplateField, value: &Option<String>) -> Result<()> {
    if let Some(template) = value {
        let parsed = render::parse(field, template).map_err(|e| template_error(field, e))?;
        if let Some(needs) = parsed.missing_identity(field) {
            let name = field.label();
            return Err(Error::bad(
                "naming_format_not_identifying",
                format!("{name} must contain {needs}; otherwise different items get the same name"),
            ));
        }
    }
    Ok(())
}
/// A saved format that no longer passes validation. Older versions accepted more, and the stored
/// text is never changed without the user.
#[derive(Debug, Serialize, ts_rs::TS)]
pub struct NamingFormatProblem {
    pub field: &'static str,
    pub message: String,
}
fn format_problems(formats: &[(TemplateField, &Option<String>)]) -> Vec<NamingFormatProblem> {
    formats
        .iter()
        .filter_map(|(field, value)| {
            let error = validate_template(*field, value).err()?;
            Some(NamingFormatProblem {
                field: field.name(),
                message: error.message.into_owned(),
            })
        })
        .collect()
}
fn render_error(error: render::RenderError) -> Error {
    use render::RenderError as E;
    match error {
        E::DomainMismatch => Error::internal(
            "naming_render_domain_mismatch",
            "Naming renderer received facts for the wrong media domain",
        ),
        E::IllegalCharacter => Error::bad(
            "invalid_naming_examples",
            "Example rendering hit a character that replace_illegal_characters=false does not allow",
        ),
        E::InvalidEpisodeSet
        | E::NeedsPolicy
        | E::MissingAbsoluteNumber
        | E::MissingAirDate
        | E::MissingMembershipToken
        | E::ComponentTooLong => Error::bad(
            "invalid_naming_examples",
            "Complete naming facts or an explicit multi-episode policy are required",
        ),
        E::EmptyComponent => Error::bad(
            "invalid_naming_examples",
            "Example rendering produced an empty path component",
        ),
    }
}
fn render_field(
    field: TemplateField,
    template: Option<&str>,
    facts: RenderFacts<'_>,
    config: &RenderConfig<'_>,
) -> Result<Option<String>> {
    let Some(template) = template else {
        return Ok(None);
    };
    let parsed = render::parse(field, template).map_err(|e| template_error(field, e))?;
    let rendered = match facts {
        RenderFacts::Episode(f) if field == TemplateField::AnimeEpisode => {
            render::render_episode_set(
                &parsed,
                &render::EpisodeSetNamingFacts::from_single(f, Some(47)),
                None,
                config,
            )
        }
        _ => render::render(&parsed, facts, config),
    }
    .map_err(render_error)?;
    Ok(Some(rendered))
}
/// A representative single episode, used only to render `/examples` previews.
fn example_episode_facts() -> render::EpisodeNamingFacts {
    render::EpisodeNamingFacts {
        series_title: "Halcyon Vale".into(),
        anime: false,
        season: 3,
        episode: 7,
        episode_title: Some("The Long Dark".into()),
        quality_title: "WEBDL-1080p".into(),
        revision: None,
        custom_formats: vec!["Surround Sound".into(), "x265".into()],
        air_date: Some("2024-05-14".into()),
        item: render::ItemNamingFacts {
            year: Some(2022),
            tvdb_id: Some(12345),
            tmdb_id: Some(12345),
            imdb_id: Some("tt0012345".into()),
        },
        release: render::ReleaseNamingFacts {
            group: Some("HRBR".into()),
            filename: Some("Harbor.Sample".into()),
            title: Some("Halcyon.Vale.S03E07.The.Long.Dark.1080p.WEB-DL.H.264-HRBR".into()),
            media: media::MediaNamingFacts::example(),
            tvmaze_id: Some(67890),
            season_title: Some("Winter".into()),
            release_hash: None,
        },
    }
}
async fn movie_catalog(
    c: &Connection,
    movie: Option<i64>,
    tmdb: Option<i64>,
) -> libsql::Result<render::MovieCatalog> {
    let Some(row) = c
        .query(
            "SELECT d.original_title,d.certification,d.translations_json,
            (SELECT co.title FROM movie_collection_members cm
             JOIN movie_collections co ON co.id=cm.collection_id
             WHERE cm.metadata_id=d.id ORDER BY co.tmdb_id IS NULL,co.id LIMIT 1)
         FROM movie_metadata d WHERE d.id=COALESCE(
            (SELECT metadata_id FROM movies WHERE id=?1),
            (SELECT id FROM movie_metadata WHERE tmdb_id=?2 ORDER BY id LIMIT 1))",
            params![movie, tmdb],
        )
        .await?
        .next()
        .await?
    else {
        return Ok(Default::default());
    };
    Ok(render::MovieCatalog {
        original: row.get(0)?,
        certification: row.get(1)?,
        translations: row
            .get::<Option<String>>(2)?
            .as_deref()
            .and_then(crate::metadata::description::parse_translations)
            .unwrap_or_default(),
        collection: row.get(3)?,
    })
}

/// A representative single movie, used only to render `/examples` previews.
fn example_movie_facts() -> render::MovieNamingFacts {
    render::MovieNamingFacts {
        catalog: render::MovieCatalog {
            original: Some("Le Port errant".into()),
            collection: Some("The Harbor Collection".into()),
            certification: Some("PG-13".into()),
            translations: vec![crate::metadata::TitleTranslation {
                language: "de".into(),
                title: "Der wandernde Hafen".into(),
            }],
        },
        movie_title: "The Wandering Harbor".into(),
        release_year: Some(2023),
        edition: Some("Director's Cut".into()),
        quality_title: "Bluray-1080p".into(),
        revision: None,
        custom_formats: vec!["Surround Sound".into(), "x265".into()],
        item: render::ItemNamingFacts {
            year: None,
            tvdb_id: None,
            tmdb_id: Some(12345),
            imdb_id: Some("tt0012345".into()),
        },
        release: render::ReleaseNamingFacts {
            group: Some("HRBR".into()),
            filename: Some("Harbor.Sample".into()),
            title: Some("The.Wandering.Harbor.2023.3D.1080p.BluRay.x264-HRBR".into()),
            media: media::MediaNamingFacts::example(),
            tvmaze_id: None,
            ..Default::default()
        },
    }
}

fn stored_bool(value: i64) -> Result<bool> {
    match value {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(corrupt()),
    }
}
struct Row {
    revision: i64,
    rename_enabled: bool,
    replace_illegal_characters: bool,
    colon_replacement: String,
    custom_colon_replacement: Option<String>,
    standard_episode_format: Option<String>,
    daily_episode_format: Option<String>,
    anime_episode_format: Option<String>,
    series_folder_format: Option<String>,
    season_folder_format: Option<String>,
    specials_folder_format: Option<String>,
    multi_episode_style: Option<i64>,
    standard_movie_format: Option<String>,
    movie_folder_format: Option<String>,
}
async fn fetch(conn: &Connection, domain: &'static str) -> Result<Row> {
    let row = conn
        .query(
            "SELECT revision,rename_enabled,replace_illegal_characters,colon_replacement,custom_colon_replacement,standard_episode_format,daily_episode_format,anime_episode_format,series_folder_format,season_folder_format,specials_folder_format,multi_episode_style,standard_movie_format,movie_folder_format FROM naming_settings WHERE domain=?",
            [domain],
        )
        .await?
        .next()
        .await?
        .ok_or_else(corrupt)?;
    Ok(Row {
        revision: row.get(0)?,
        rename_enabled: stored_bool(row.get(1)?)?,
        replace_illegal_characters: stored_bool(row.get(2)?)?,
        colon_replacement: row.get(3)?,
        custom_colon_replacement: row.get(4)?,
        standard_episode_format: row.get(5)?,
        daily_episode_format: row.get(6)?,
        anime_episode_format: row.get(7)?,
        series_folder_format: row.get(8)?,
        season_folder_format: row.get(9)?,
        specials_folder_format: row.get(10)?,
        multi_episode_style: row.get(11)?,
        standard_movie_format: row.get(12)?,
        movie_folder_format: row.get(13)?,
    })
}
pub(crate) fn needs_air_date(daily_format: &str) -> bool {
    render::parse(TemplateField::DailyEpisode, daily_format)
        .is_ok_and(|template| template.uses_air_date())
}
/// The format that names an episode. An empty daily or anime format uses the standard one, and so
/// does a daily episode without the air date its format needs. `daily` is whether the daily format
/// needs an air date, if there is one; `dated` is whether every episode in the file has one.
pub(crate) fn episode_field(
    series_type: Option<&str>,
    dated: bool,
    daily: Option<bool>,
    anime: bool,
) -> TemplateField {
    match series_type {
        Some("daily") if daily.is_some_and(|needs_date| dated || !needs_date) => {
            TemplateField::DailyEpisode
        }
        Some("anime") if anime => TemplateField::AnimeEpisode,
        _ => TemplateField::StandardEpisode,
    }
}
async fn finish<T>(tx: libsql::Transaction, outcome: Result<T>) -> Result<T> {
    match outcome {
        Ok(value) => {
            tx.commit().await?;
            Ok(value)
        }
        Err(error) => {
            tx.rollback().await?;
            Err(error)
        }
    }
}
fn revision_in_range(revision: i64) -> Result<()> {
    if !(1..9007199254740991).contains(&revision) {
        return Err(bad("revision out of range"));
    }
    Ok(())
}
/// A plain `Option<T>` field silently defaults to `None` when its key is entirely
/// absent from the JSON body — fine for the examples query, wrong for a full-
/// replacement PUT. Attaching a custom deserializer (even one this trivial)
/// suppresses that default, so the key must be present; its value may still be
/// `null`. Matches `providers::required_nullable`.
fn required_nullable<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> std::result::Result<Option<T>, D::Error> {
    Option::<T>::deserialize(deserializer)
}

#[derive(Debug, Serialize, ts_rs::TS)]
pub struct TvNamingConfig {
    pub revision: i64,
    pub rename_enabled: bool,
    pub replace_illegal_characters: bool,
    pub colon_replacement: ColonReplacement,
    pub custom_colon_replacement: Option<String>,
    pub standard_episode_format: Option<String>,
    pub daily_episode_format: Option<String>,
    pub anime_episode_format: Option<String>,
    pub series_folder_format: Option<String>,
    pub season_folder_format: Option<String>,
    pub specials_folder_format: Option<String>,
    pub multi_episode_style: Option<i64>,
    /// Present only when a saved format needs attention.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<NamingFormatProblem>>", optional)]
    pub format_problems: Vec<NamingFormatProblem>,
}
#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct TvNamingUpdate {
    pub revision: i64,
    pub rename_enabled: bool,
    pub replace_illegal_characters: bool,
    pub colon_replacement: ColonReplacement,
    #[serde(deserialize_with = "required_nullable")]
    pub custom_colon_replacement: Option<String>,
    #[serde(deserialize_with = "required_nullable")]
    pub standard_episode_format: Option<String>,
    #[serde(deserialize_with = "required_nullable")]
    pub daily_episode_format: Option<String>,
    #[serde(deserialize_with = "required_nullable")]
    pub anime_episode_format: Option<String>,
    #[serde(deserialize_with = "required_nullable")]
    pub series_folder_format: Option<String>,
    #[serde(deserialize_with = "required_nullable")]
    pub season_folder_format: Option<String>,
    #[serde(deserialize_with = "required_nullable")]
    pub specials_folder_format: Option<String>,
    #[serde(deserialize_with = "required_nullable")]
    pub multi_episode_style: Option<i64>,
}
fn to_tv_resource(row: Row) -> Result<TvNamingConfig> {
    let format_problems = format_problems(&[
        (TemplateField::StandardEpisode, &row.standard_episode_format),
        (TemplateField::DailyEpisode, &row.daily_episode_format),
        (TemplateField::AnimeEpisode, &row.anime_episode_format),
        (TemplateField::SeriesFolder, &row.series_folder_format),
        (TemplateField::SeasonFolder, &row.season_folder_format),
        (TemplateField::SpecialsFolder, &row.specials_folder_format),
    ]);
    Ok(TvNamingConfig {
        format_problems,
        revision: row.revision,
        rename_enabled: row.rename_enabled,
        replace_illegal_characters: row.replace_illegal_characters,
        colon_replacement: colon_from_db(&row.colon_replacement)?,
        custom_colon_replacement: row.custom_colon_replacement,
        standard_episode_format: row.standard_episode_format,
        daily_episode_format: row.daily_episode_format,
        anime_episode_format: row.anime_episode_format,
        series_folder_format: row.series_folder_format,
        season_folder_format: row.season_folder_format,
        specials_folder_format: row.specials_folder_format,
        multi_episode_style: row.multi_episode_style,
    })
}
pub(crate) fn validate_tv(input: &TvNamingUpdate) -> Result<()> {
    revision_in_range(input.revision)?;
    validate_common(
        input.colon_replacement,
        input.custom_colon_replacement.as_deref(),
    )?;
    validate_multi_episode_style(input.multi_episode_style)?;
    validate_template(
        TemplateField::StandardEpisode,
        &input.standard_episode_format,
    )?;
    validate_template(TemplateField::DailyEpisode, &input.daily_episode_format)?;
    validate_template(TemplateField::AnimeEpisode, &input.anime_episode_format)?;
    validate_template(TemplateField::SeriesFolder, &input.series_folder_format)?;
    validate_template(TemplateField::SeasonFolder, &input.season_folder_format)?;
    validate_template(TemplateField::SpecialsFolder, &input.specials_folder_format)?;
    Ok(())
}

#[derive(Debug, Serialize, ts_rs::TS)]
pub struct MovieNamingConfig {
    pub revision: i64,
    pub rename_enabled: bool,
    pub replace_illegal_characters: bool,
    pub colon_replacement: ColonReplacement,
    pub custom_colon_replacement: Option<String>,
    pub standard_movie_format: Option<String>,
    pub movie_folder_format: Option<String>,
    /// Present only when a saved format needs attention.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<NamingFormatProblem>>", optional)]
    pub format_problems: Vec<NamingFormatProblem>,
}
#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct MovieNamingUpdate {
    pub revision: i64,
    pub rename_enabled: bool,
    pub replace_illegal_characters: bool,
    pub colon_replacement: ColonReplacement,
    #[serde(deserialize_with = "required_nullable")]
    pub custom_colon_replacement: Option<String>,
    #[serde(deserialize_with = "required_nullable")]
    pub standard_movie_format: Option<String>,
    #[serde(deserialize_with = "required_nullable")]
    pub movie_folder_format: Option<String>,
}
fn to_movie_resource(row: Row) -> Result<MovieNamingConfig> {
    let format_problems = format_problems(&[
        (TemplateField::StandardMovie, &row.standard_movie_format),
        (TemplateField::MovieFolder, &row.movie_folder_format),
    ]);
    Ok(MovieNamingConfig {
        format_problems,
        revision: row.revision,
        rename_enabled: row.rename_enabled,
        replace_illegal_characters: row.replace_illegal_characters,
        colon_replacement: colon_from_db(&row.colon_replacement)?,
        custom_colon_replacement: row.custom_colon_replacement,
        standard_movie_format: row.standard_movie_format,
        movie_folder_format: row.movie_folder_format,
    })
}
pub(crate) fn validate_movies(input: &MovieNamingUpdate) -> Result<()> {
    revision_in_range(input.revision)?;
    validate_common(
        input.colon_replacement,
        input.custom_colon_replacement.as_deref(),
    )?;
    validate_template(TemplateField::StandardMovie, &input.standard_movie_format)?;
    validate_template(TemplateField::MovieFolder, &input.movie_folder_format)?;
    Ok(())
}

#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(optional_fields)]
pub struct TvNamingExamplesQuery {
    pub rename_enabled: Option<bool>,
    pub replace_illegal_characters: Option<bool>,
    pub colon_replacement: Option<ColonReplacement>,
    pub custom_colon_replacement: Option<String>,
    pub standard_episode_format: Option<String>,
    pub daily_episode_format: Option<String>,
    pub anime_episode_format: Option<String>,
    pub series_folder_format: Option<String>,
    pub season_folder_format: Option<String>,
    pub specials_folder_format: Option<String>,
    pub multi_episode_style: Option<i64>,
    // Full draft semantics for the multi specimens only: omitted templates/style are NULL.
    pub multi_episode_draft: Option<bool>,
}
#[derive(Serialize, ts_rs::TS)]
pub struct TvNamingExamples {
    pub standard_episode_format: Option<String>,
    pub daily_episode_format: Option<String>,
    pub anime_episode_format: Option<String>,
    pub series_folder_format: Option<String>,
    pub season_folder_format: Option<String>,
    pub specials_folder_format: Option<String>,
    pub multi_episode_examples: Vec<MultiEpisodeNamingExample>,
}
#[derive(Debug, Serialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub enum MultiEpisodeExampleStatus {
    Rendered,
    Preserved,
    NeedsPolicy,
    Invalid,
}
#[derive(Debug, Serialize, ts_rs::TS)]
pub struct MultiEpisodeNamingExample {
    // Constructed from the three trusted filename field names only.
    pub field: String,
    pub contiguous: bool,
    pub episodes: Vec<i64>,
    pub status: MultiEpisodeExampleStatus,
    pub filename: Option<String>,
    pub reason: Option<String>,
}

#[derive(Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
#[ts(optional_fields)]
pub struct MovieNamingExamplesQuery {
    pub rename_enabled: Option<bool>,
    pub replace_illegal_characters: Option<bool>,
    pub colon_replacement: Option<ColonReplacement>,
    pub custom_colon_replacement: Option<String>,
    pub standard_movie_format: Option<String>,
    pub movie_folder_format: Option<String>,
}
#[derive(Serialize, ts_rs::TS)]
pub struct MovieNamingExamples {
    pub standard_movie_format: Option<String>,
    pub movie_folder_format: Option<String>,
}

#[derive(Clone)]
struct Context {
    db: Arc<Database>,
}
// Reuse validated settings and representative rendering in compatibility
// routes without exposing private naming errors or accepting raw paths.
pub(crate) async fn tv_config(
    db: Arc<Database>,
) -> std::result::Result<TvNamingConfig, axum::response::Response> {
    get_tv(State(Context { db }))
        .await
        .map(|v| v.0)
        .map_err(axum::response::IntoResponse::into_response)
}
pub(crate) async fn movie_config(
    db: Arc<Database>,
) -> std::result::Result<MovieNamingConfig, axum::response::Response> {
    get_movies(State(Context { db }))
        .await
        .map(|v| v.0)
        .map_err(axum::response::IntoResponse::into_response)
}
pub(crate) async fn save_tv_config(
    db: Arc<Database>,
    input: TvNamingUpdate,
) -> std::result::Result<(), axum::response::Response> {
    put_tv(State(Context { db }), Ok(Json(input)))
        .await
        .map(|_| ())
        .map_err(axum::response::IntoResponse::into_response)
}
pub(crate) async fn save_movie_config(
    db: Arc<Database>,
    input: MovieNamingUpdate,
) -> std::result::Result<(), axum::response::Response> {
    put_movies(State(Context { db }), Ok(Json(input)))
        .await
        .map(|_| ())
        .map_err(axum::response::IntoResponse::into_response)
}
pub(crate) async fn tv_samples(
    db: Arc<Database>,
    query: TvNamingExamplesQuery,
) -> std::result::Result<TvNamingExamples, axum::response::Response> {
    examples_tv(State(Context { db }), Ok(Query(query)))
        .await
        .map(|v| v.0)
        .map_err(axum::response::IntoResponse::into_response)
}
pub(crate) async fn movie_samples(
    db: Arc<Database>,
    query: MovieNamingExamplesQuery,
) -> std::result::Result<MovieNamingExamples, axum::response::Response> {
    examples_movies(State(Context { db }), Ok(Query(query)))
        .await
        .map(|v| v.0)
        .map_err(axum::response::IntoResponse::into_response)
}

pub fn router(db: Arc<Database>) -> Router {
    let previews = movie_preview::router(db.clone()).merge(plan::router(db.clone()));
    let tv = Router::new()
        .route("/api/v1/tv/config/naming", get(get_tv).put(put_tv))
        .route("/api/v1/tv/config/naming/examples", get(examples_tv))
        .route("/api/v1/tv/config/naming/title-folder", get(folder_tv))
        .with_state(Context { db: db.clone() });
    let movies = Router::new()
        .route(
            "/api/v1/movies/config/naming",
            get(get_movies).put(put_movies),
        )
        .route(
            "/api/v1/movies/config/naming/examples",
            get(examples_movies),
        )
        .route(
            "/api/v1/movies/config/naming/title-folder",
            get(folder_movies),
        )
        .with_state(Context { db });
    tv.merge(movies)
        .merge(previews)
        .layer(DefaultBodyLimit::max(32 * 1024))
}

async fn get_tv(State(ctx): State<Context>) -> Result<Json<TvNamingConfig>> {
    let conn = ctx.db.connect().await?;
    current_tv(&conn).await.map(Json)
}

pub(crate) async fn current_tv(conn: &Connection) -> Result<TvNamingConfig> {
    to_tv_resource(fetch(conn, "tv").await?)
}
async fn put_tv(
    State(ctx): State<Context>,
    input: std::result::Result<Json<TvNamingUpdate>, JsonRejection>,
) -> Result<Json<TvNamingConfig>> {
    let input = input
        .map_err(|_| bad("Expected documented TV naming JSON fields and types"))?
        .0;
    validate_tv(&input)?;
    let conn = ctx.db.connect().await?;
    let tx = conn
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    let outcome = async {
        save_tv(&tx, input).await?;
        to_tv_resource(fetch(&tx, "tv").await?)
    }
    .await;
    finish(tx, outcome).await.map(Json)
}

pub(crate) async fn save_tv(conn: &Connection, input: TvNamingUpdate) -> Result<()> {
    let changed = conn
            .execute(
                "UPDATE naming_settings SET rename_enabled=?,replace_illegal_characters=?,colon_replacement=?,custom_colon_replacement=?,standard_episode_format=?,daily_episode_format=?,anime_episode_format=?,series_folder_format=?,season_folder_format=?,specials_folder_format=?,multi_episode_style=?,revision=revision+1 WHERE domain='tv' AND revision=?",
                params![
                    i64::from(input.rename_enabled),
                    i64::from(input.replace_illegal_characters),
                    colon_to_db(input.colon_replacement),
                    input.custom_colon_replacement,
                    input.standard_episode_format,
                    input.daily_episode_format,
                    input.anime_episode_format,
                    input.series_folder_format,
                    input.season_folder_format,
                    input.specials_folder_format,
                    input.multi_episode_style,
                    input.revision
                ],
            )
            .await?;
    if changed != 1 {
        return Err(conflict());
    }
    Ok(())
}
async fn examples_tv(
    State(ctx): State<Context>,
    query: std::result::Result<Query<TvNamingExamplesQuery>, QueryRejection>,
) -> Result<Json<TvNamingExamples>> {
    let query = query
        .map_err(|_| bad("Invalid TV naming examples query"))?
        .0;
    validate_multi_episode_style(query.multi_episode_style)?;
    if query.multi_episode_draft == Some(true) && query.rename_enabled.is_none() {
        return Err(bad("rename_enabled is required for a multi-episode draft"));
    }
    let conn = ctx.db.connect().await?;
    let row = fetch(&conn, "tv").await?;
    let replace_illegal_characters = query
        .replace_illegal_characters
        .unwrap_or(row.replace_illegal_characters);
    let colon = query
        .colon_replacement
        .unwrap_or(colon_from_db(&row.colon_replacement)?);
    // The stored custom text only carries over when the *effective* (possibly
    // overridden) mode is still Custom; otherwise a query that previews a
    // different mode would spuriously fail validate_common's "only valid when
    // custom" check against a stored value the caller never asked to see.
    let custom = if colon == ColonReplacement::Custom {
        query
            .custom_colon_replacement
            .clone()
            .or_else(|| row.custom_colon_replacement.clone())
    } else {
        query.custom_colon_replacement.clone()
    };
    validate_common(colon, custom.as_deref())?;
    let config = RenderConfig {
        replace_illegal_characters,
        colon: colon_policy(colon, custom.as_deref()),
    };
    let multi_episode_examples = multi_examples(&query, &row, &config);
    let facts = example_episode_facts();
    let facts = RenderFacts::Episode(&facts);
    Ok(Json(TvNamingExamples {
        multi_episode_examples,
        standard_episode_format: render_field(
            TemplateField::StandardEpisode,
            query
                .standard_episode_format
                .as_deref()
                .or(row.standard_episode_format.as_deref()),
            facts,
            &config,
        )?,
        daily_episode_format: render_field(
            TemplateField::DailyEpisode,
            query
                .daily_episode_format
                .as_deref()
                .or(row.daily_episode_format.as_deref()),
            facts,
            &config,
        )?,
        anime_episode_format: render_field(
            TemplateField::AnimeEpisode,
            query
                .anime_episode_format
                .as_deref()
                .or(row.anime_episode_format.as_deref()),
            facts,
            &config,
        )?,
        series_folder_format: render_field(
            TemplateField::SeriesFolder,
            query
                .series_folder_format
                .as_deref()
                .or(row.series_folder_format.as_deref()),
            facts,
            &config,
        )?,
        season_folder_format: render_field(
            TemplateField::SeasonFolder,
            query
                .season_folder_format
                .as_deref()
                .or(row.season_folder_format.as_deref()),
            facts,
            &config,
        )?,
        specials_folder_format: render_field(
            TemplateField::SpecialsFolder,
            query
                .specials_folder_format
                .as_deref()
                .or(row.specials_folder_format.as_deref()),
            facts,
            &config,
        )?,
    }))
}

fn multi_examples(
    query: &TvNamingExamplesQuery,
    row: &Row,
    config: &RenderConfig<'_>,
) -> Vec<MultiEpisodeNamingExample> {
    use render::{EpisodeMemberNamingFacts, EpisodeSetNamingFacts, MultiEpisodeStyle};
    let draft = query.multi_episode_draft == Some(true);
    let style = if draft {
        query.multi_episode_style
    } else {
        query.multi_episode_style.or(row.multi_episode_style)
    }
    .and_then(|v| MultiEpisodeStyle::try_from(v).ok());
    let rename = query.rename_enabled.unwrap_or(row.rename_enabled);
    let chosen = |provided: &Option<String>, stored: &Option<String>| {
        provided
            .clone()
            .or_else(|| if draft { None } else { stored.clone() })
    };
    let standard = chosen(&query.standard_episode_format, &row.standard_episode_format);
    let mut result = Vec::with_capacity(6);
    for (field, provided, stored) in [
        (
            TemplateField::StandardEpisode,
            &query.standard_episode_format,
            &row.standard_episode_format,
        ),
        (
            TemplateField::DailyEpisode,
            &query.daily_episode_format,
            &row.daily_episode_format,
        ),
        (
            TemplateField::AnimeEpisode,
            &query.anime_episode_format,
            &row.anime_episode_format,
        ),
    ] {
        // As for imports, an empty daily or anime format uses the standard one.
        let own = chosen(provided, stored);
        let format = if own.is_some() {
            field
        } else {
            TemplateField::StandardEpisode
        };
        let template = own.as_deref().or(standard.as_deref());
        for contiguous in [true, false] {
            let episodes = if contiguous {
                vec![7, 8, 9]
            } else {
                vec![7, 8, 10]
            };
            let facts = EpisodeSetNamingFacts {
                series_title: "Halcyon Vale".into(),
                anime: field == TemplateField::AnimeEpisode,
                members: episodes
                    .iter()
                    .map(|n| EpisodeMemberNamingFacts {
                        episode_id: *n,
                        season: 3,
                        episode: *n,
                        title: Some(format!("Chapter {n}")),
                        air_date: Some(format!("2024-05-{:02}", n + 7)),
                        absolute_episode_number: Some(n + 40),
                    })
                    .collect(),
                quality_title: "WEBDL-1080p".into(),
                revision: None,
                custom_formats: Vec::new(),
                item: example_episode_facts().item,
                release: example_episode_facts().release,
            };
            let original = if contiguous {
                "Halcyon.Vale.S03E07E08E09.mkv"
            } else {
                "Halcyon.Vale.S03E07E08E10.mkv"
            };
            let (status, filename, reason) = if !rename || template.is_none() {
                (
                    MultiEpisodeExampleStatus::Preserved,
                    Some(original.to_owned()),
                    Some(
                        if !rename {
                            "rename_disabled"
                        } else {
                            "template_unset"
                        }
                        .to_owned(),
                    ),
                )
            } else {
                match render::parse(format, template.unwrap())
                    .map_err(|_| "invalid_template")
                    .and_then(|t| {
                        render::render_episode_set(&t, &facts, style, config).map_err(|e| match e {
                            render::RenderError::NeedsPolicy => "multi_episode_style_required",
                            render::RenderError::MissingMembershipToken => {
                                "membership_token_required"
                            }
                            render::RenderError::MissingAbsoluteNumber => {
                                "absolute_number_required"
                            }
                            render::RenderError::MissingAirDate => "air_date_required",
                            render::RenderError::ComponentTooLong => "filename_too_long",
                            _ => "render_failed",
                        })
                    }) {
                    Ok(stem) if stem.len() + 4 <= render::MAX_COMPONENT_BYTES => (
                        MultiEpisodeExampleStatus::Rendered,
                        Some(format!("{stem}.mkv")),
                        None,
                    ),
                    Ok(_) => (
                        MultiEpisodeExampleStatus::Invalid,
                        None,
                        Some("filename_too_long".into()),
                    ),
                    Err("multi_episode_style_required") => (
                        MultiEpisodeExampleStatus::NeedsPolicy,
                        None,
                        Some("multi_episode_style_required".into()),
                    ),
                    Err(reason) => (
                        MultiEpisodeExampleStatus::Invalid,
                        None,
                        Some(reason.into()),
                    ),
                }
            };
            result.push(MultiEpisodeNamingExample {
                field: field.name().into(),
                contiguous,
                episodes,
                status,
                filename,
                reason,
            });
        }
    }
    result
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TitleFolderQuery {
    title: String,
    year: Option<i64>,
    tvdb_id: Option<i64>,
    tmdb_id: Option<i64>,
    tvmaze_id: Option<i64>,
    imdb_id: Option<String>,
}
/// The folder that the saved format, or its default, gives a title that is about to be added. `None`
/// when the format nests folders: adding a title creates one directory, never its parents.
#[derive(Debug, Serialize, ts_rs::TS)]
pub struct TitleFolder {
    pub folder: Option<String>,
}
async fn folder_tv(
    State(ctx): State<Context>,
    query: std::result::Result<Query<TitleFolderQuery>, QueryRejection>,
) -> Result<Json<TitleFolder>> {
    title_folder(&ctx, true, query).await
}
async fn folder_movies(
    State(ctx): State<Context>,
    query: std::result::Result<Query<TitleFolderQuery>, QueryRejection>,
) -> Result<Json<TitleFolder>> {
    title_folder(&ctx, false, query).await
}
async fn title_folder(
    ctx: &Context,
    tv: bool,
    query: std::result::Result<Query<TitleFolderQuery>, QueryRejection>,
) -> Result<Json<TitleFolder>> {
    let query = query.map_err(|_| bad("Invalid title folder query"))?.0;
    if query.title.trim().is_empty() || query.title.len() > MAX_TITLE_BYTES {
        return Err(bad("title must be 1 to 1024 bytes"));
    }
    let c = ctx.db.connect().await?;
    // An ID the caller does not know yet is left out, as it is for a title without one.
    let item = render::ItemNamingFacts {
        year: query.year,
        tvdb_id: query.tvdb_id,
        tmdb_id: query.tmdb_id,
        imdb_id: query.imdb_id,
    };
    let domain = if tv {
        crate::api::MediaDomain::Tv
    } else {
        crate::api::MediaDomain::Movies
    };
    let folder = match plan::TitleFolders::read(&c, domain).await {
        Ok(folders) => {
            folders
                .name_with_tvmaze(&c, &query.title, item, query.tvmaze_id)
                .await
        }
        Err(e) => Err(e),
    };
    let folder = match folder {
        Ok(name) => Some(name),
        Err(e) if e.1 == "title_folder_unavailable" => None,
        Err(e) => {
            return Err(Error {
                status: e.0,
                code: e.1,
                message: e.2.into(),
            });
        }
    };
    Ok(Json(TitleFolder {
        folder: folder.filter(|name| !name.contains('/')),
    }))
}
async fn get_movies(State(ctx): State<Context>) -> Result<Json<MovieNamingConfig>> {
    let conn = ctx.db.connect().await?;
    current_movies(&conn).await.map(Json)
}

pub(crate) async fn current_movies(conn: &Connection) -> Result<MovieNamingConfig> {
    to_movie_resource(fetch(conn, "movies").await?)
}
async fn put_movies(
    State(ctx): State<Context>,
    input: std::result::Result<Json<MovieNamingUpdate>, JsonRejection>,
) -> Result<Json<MovieNamingConfig>> {
    let input = input
        .map_err(|_| bad("Expected documented movie naming JSON fields and types"))?
        .0;
    validate_movies(&input)?;
    let conn = ctx.db.connect().await?;
    let tx = conn
        .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
        .await?;
    let outcome = async {
        save_movies(&tx, input).await?;
        to_movie_resource(fetch(&tx, "movies").await?)
    }
    .await;
    finish(tx, outcome).await.map(Json)
}

pub(crate) async fn save_movies(conn: &Connection, input: MovieNamingUpdate) -> Result<()> {
    let changed = conn
            .execute(
                "UPDATE naming_settings SET rename_enabled=?,replace_illegal_characters=?,colon_replacement=?,custom_colon_replacement=?,standard_movie_format=?,movie_folder_format=?,revision=revision+1 WHERE domain='movies' AND revision=?",
                params![
                    i64::from(input.rename_enabled),
                    i64::from(input.replace_illegal_characters),
                    colon_to_db(input.colon_replacement),
                    input.custom_colon_replacement,
                    input.standard_movie_format,
                    input.movie_folder_format,
                    input.revision
                ],
            )
            .await?;
    if changed != 1 {
        return Err(conflict());
    }
    Ok(())
}
async fn examples_movies(
    State(ctx): State<Context>,
    query: std::result::Result<Query<MovieNamingExamplesQuery>, QueryRejection>,
) -> Result<Json<MovieNamingExamples>> {
    let query = query
        .map_err(|_| bad("Invalid movie naming examples query"))?
        .0;
    let conn = ctx.db.connect().await?;
    let row = fetch(&conn, "movies").await?;
    let replace_illegal_characters = query
        .replace_illegal_characters
        .unwrap_or(row.replace_illegal_characters);
    let colon = query
        .colon_replacement
        .unwrap_or(colon_from_db(&row.colon_replacement)?);
    let custom = if colon == ColonReplacement::Custom {
        query
            .custom_colon_replacement
            .clone()
            .or_else(|| row.custom_colon_replacement.clone())
    } else {
        query.custom_colon_replacement.clone()
    };
    validate_common(colon, custom.as_deref())?;
    let config = RenderConfig {
        replace_illegal_characters,
        colon: colon_policy(colon, custom.as_deref()),
    };
    let facts = example_movie_facts();
    let facts = RenderFacts::Movie(&facts);
    Ok(Json(MovieNamingExamples {
        standard_movie_format: render_field(
            TemplateField::StandardMovie,
            query
                .standard_movie_format
                .as_deref()
                .or(row.standard_movie_format.as_deref()),
            facts,
            &config,
        )?,
        movie_folder_format: render_field(
            TemplateField::MovieFolder,
            query
                .movie_folder_format
                .as_deref()
                .or(row.movie_folder_format.as_deref()),
            facts,
            &config,
        )?,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Database;
    use axum::http::Uri;
    use std::path::PathBuf;

    struct Sandbox(PathBuf);
    impl Sandbox {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!("hrrdarr-naming-api-{}", Uuid::new_v4()));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Sandbox {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).unwrap();
        }
    }
    async fn open() -> (Sandbox, Context) {
        let sandbox = Sandbox::new();
        let db = Arc::new(Database::open_local(sandbox.0.join("db")).await.unwrap());
        (sandbox, Context { db })
    }
    fn tv_update(revision: i64) -> TvNamingUpdate {
        TvNamingUpdate {
            revision,
            rename_enabled: true,
            replace_illegal_characters: true,
            colon_replacement: ColonReplacement::Dash,
            custom_colon_replacement: None,
            standard_episode_format: Some("{Series Title} S{season:00}E{episode:00}".into()),
            daily_episode_format: None,
            anime_episode_format: None,
            series_folder_format: None,
            season_folder_format: None,
            specials_folder_format: None,
            multi_episode_style: None,
        }
    }
    fn movie_update(revision: i64) -> MovieNamingUpdate {
        MovieNamingUpdate {
            revision,
            rename_enabled: true,
            replace_illegal_characters: true,
            colon_replacement: ColonReplacement::Dash,
            custom_colon_replacement: None,
            standard_movie_format: Some("{Movie Title}".into()),
            movie_folder_format: None,
        }
    }
    #[tokio::test]
    async fn tv_put_round_trips_bumps_revision_and_rejects_stale_revision() {
        let (_sandbox, ctx) = open().await;
        // Reasoning: 0257_season_folder_defaults advances initial TV naming revision from 2 to 3.
        let updated = put_tv(State(ctx.clone()), Ok(Json(tv_update(3))))
            .await
            .unwrap()
            .0;
        assert_eq!(updated.revision, 4);
        assert!(updated.rename_enabled);
        assert_eq!(
            updated.standard_episode_format.as_deref(),
            // The saved standard template must distinguish episodes.
            Some("{Series Title} S{season:00}E{episode:00}")
        );
        let fetched = get_tv(State(ctx.clone())).await.unwrap().0;
        assert_eq!(fetched.revision, 4);
        let stale = put_tv(State(ctx), Ok(Json(tv_update(3))))
            .await
            .unwrap_err();
        assert_eq!(stale.status, StatusCode::CONFLICT);
        assert_eq!(stale.code, "naming_revision_conflict");
    }
    #[tokio::test]
    async fn movie_put_round_trips_bumps_revision_and_rejects_stale_revision() {
        let (_sandbox, ctx) = open().await;
        let updated = put_movies(State(ctx.clone()), Ok(Json(movie_update(1))))
            .await
            .unwrap()
            .0;
        assert_eq!(updated.revision, 2);
        let fetched = get_movies(State(ctx.clone())).await.unwrap().0;
        assert_eq!(fetched.revision, 2);
        let stale = put_movies(State(ctx), Ok(Json(movie_update(1))))
            .await
            .unwrap_err();
        assert_eq!(stale.status, StatusCode::CONFLICT);
        assert_eq!(stale.code, "naming_revision_conflict");
    }
    #[tokio::test]
    async fn examples_can_preview_a_different_colon_mode_than_the_stored_custom_one() {
        let (_sandbox, ctx) = open().await;
        let mut custom = tv_update(3);
        custom.colon_replacement = ColonReplacement::Custom;
        custom.custom_colon_replacement = Some("~".into());
        let _ = put_tv(State(ctx.clone()), Ok(Json(custom))).await.unwrap();
        // Overriding away from `custom` without supplying new custom text must not
        // inherit the stored custom text and fail validation against the override.
        let query = TvNamingExamplesQuery {
            multi_episode_style: None,
            multi_episode_draft: None,
            rename_enabled: None,
            replace_illegal_characters: None,
            colon_replacement: Some(ColonReplacement::Smart),
            custom_colon_replacement: None,
            standard_episode_format: None,
            daily_episode_format: None,
            anime_episode_format: None,
            series_folder_format: None,
            season_folder_format: None,
            specials_folder_format: None,
        };
        let result = examples_tv(State(ctx), Ok(Query(query))).await;
        assert!(result.is_ok(), "{:?}", result.err());
    }

    #[tokio::test]
    async fn multi_examples_distinguish_saved_policy_from_cleared_draft_without_writes() {
        let (_sandbox, ctx) = open().await;
        let mut settings = tv_update(3);
        settings.rename_enabled = true;
        settings.multi_episode_style = Some(5);
        settings.standard_episode_format = Some("S{season:00}E{episode:00}".into());
        settings.daily_episode_format = Some("{Air-Date}".into());
        settings.anime_episode_format = Some("{absolute:000}".into());
        put_tv(State(ctx.clone()), Ok(Json(settings)))
            .await
            .unwrap();
        let read = |value| serde_json::from_value::<TvNamingExamplesQuery>(value).unwrap();
        let saved = examples_tv(State(ctx.clone()), Ok(Query(read(serde_json::json!({})))))
            .await
            .unwrap()
            .0;
        assert_eq!(saved.multi_episode_examples.len(), 6);
        assert!(
            saved
                .multi_episode_examples
                .iter()
                .all(|e| matches!(e.status, MultiEpisodeExampleStatus::Rendered))
        );
        for enabled in [true, false] {
            let draft = read(
                serde_json::json!({"multi_episode_draft":true,"rename_enabled":enabled,"standard_episode_format":"S{season:00}E{episode:00}","daily_episode_format":"{Air-Date}","anime_episode_format":"{absolute:000}"}),
            );
            let result = examples_tv(State(ctx.clone()), Ok(Query(draft)))
                .await
                .unwrap()
                .0;
            assert!(result.multi_episode_examples.iter().all(|e| if enabled {
                matches!(e.status, MultiEpisodeExampleStatus::NeedsPolicy) && e.filename.is_none()
            } else {
                matches!(e.status, MultiEpisodeExampleStatus::Preserved) && e.filename.is_some()
            }));
        }
        // Draft NULL templates deliberately do not reuse the configured saved templates.
        let cleared = read(
            serde_json::json!({"multi_episode_draft":true,"rename_enabled":true,"multi_episode_style":0}),
        );
        let cleared = examples_tv(State(ctx.clone()), Ok(Query(cleared)))
            .await
            .unwrap()
            .0;
        assert!(
            cleared
                .multi_episode_examples
                .iter()
                .all(|e| matches!(e.status, MultiEpisodeExampleStatus::Preserved))
        );
        assert_eq!(cleared.standard_episode_format.as_deref(), Some("S03E07"));
        // Empty daily and anime formats show what the standard one gives.
        let standard = read(
            serde_json::json!({"multi_episode_draft":true,"rename_enabled":true,"multi_episode_style":0,"standard_episode_format":"S{season:00}E{episode:00}"}),
        );
        let standard = examples_tv(State(ctx.clone()), Ok(Query(standard)))
            .await
            .unwrap()
            .0;
        assert_eq!(standard.multi_episode_examples.len(), 6);
        assert!(standard.multi_episode_examples.iter().all(|e| {
            matches!(e.status, MultiEpisodeExampleStatus::Rendered)
                && e.filename.as_deref().unwrap().starts_with("S03E07")
        }));
        for invalid in [
            serde_json::json!({"multi_episode_draft":true}),
            serde_json::json!({"multi_episode_style":6}),
        ] {
            assert!(
                examples_tv(State(ctx.clone()), Ok(Query(read(invalid))))
                    .await
                    .is_err()
            );
        }
        let after = get_tv(State(ctx)).await.unwrap().0;
        assert_eq!(after.revision, 4);
        assert_eq!(after.multi_episode_style, Some(5));
    }
    #[test]
    fn examples_query_parses_enum_and_bool_and_rejects_wrong_domain_field() {
        let uri: Uri = "/x?colon_replacement=space_dash&rename_enabled=true"
            .parse()
            .unwrap();
        let parsed = Query::<TvNamingExamplesQuery>::try_from_uri(&uri)
            .unwrap()
            .0;
        assert_eq!(parsed.colon_replacement, Some(ColonReplacement::SpaceDash));
        assert_eq!(parsed.rename_enabled, Some(true));
        let uri: Uri = "/x?standard_movie_format=X".parse().unwrap();
        assert!(Query::<TvNamingExamplesQuery>::try_from_uri(&uri).is_err());
    }
    #[test]
    fn put_json_requires_every_format_key_present_even_when_null() {
        let base = serde_json::json!({
            "revision": 1, "rename_enabled": false, "replace_illegal_characters": true,
            "colon_replacement": "smart", "custom_colon_replacement": null,
            "standard_episode_format": null, "daily_episode_format": null,
            "anime_episode_format": null, "series_folder_format": null,
            "season_folder_format": null, "specials_folder_format": null,
            "multi_episode_style": null,
        });
        assert!(serde_json::from_value::<TvNamingUpdate>(base.clone()).is_ok());
        for key in [
            "standard_episode_format",
            "multi_episode_style",
            "custom_colon_replacement",
        ] {
            let mut missing = base.clone();
            missing.as_object_mut().unwrap().remove(key);
            assert!(
                serde_json::from_value::<TvNamingUpdate>(missing).is_err(),
                "omitting {key} must be rejected, not silently treated as null"
            );
        }
    }
    #[tokio::test]
    async fn fresh_install_matches_seeded_migration_defaults() {
        let (_sandbox, ctx) = open().await;
        let conn = ctx.db.connect().await.unwrap();
        let tv = to_tv_resource(fetch(&conn, "tv").await.unwrap()).unwrap();
        assert!(!tv.rename_enabled);
        assert!(tv.replace_illegal_characters);
        assert_eq!(tv.colon_replacement, ColonReplacement::Smart);
        // Reasoning: 0257_season_folder_defaults advances initial TV naming revision from 2 to 3.
        assert_eq!(tv.revision, 3);
        assert!(tv.standard_episode_format.is_some());
        assert_eq!(tv.multi_episode_style, Some(5));
        let movies = to_movie_resource(fetch(&conn, "movies").await.unwrap()).unwrap();
        assert!(!movies.rename_enabled);
        assert!(movies.standard_movie_format.is_none());
        assert!(movies.movie_folder_format.is_none());
    }
    #[test]
    fn colon_replacement_round_trips_through_db_strings() {
        for value in [
            ColonReplacement::Delete,
            ColonReplacement::Dash,
            ColonReplacement::SpaceDash,
            ColonReplacement::SpaceDashSpace,
            ColonReplacement::Smart,
            ColonReplacement::Custom,
        ] {
            assert_eq!(colon_from_db(colon_to_db(value)).unwrap(), value);
        }
        assert!(colon_from_db("unsupported").is_err());
    }
    #[test]
    fn custom_colon_replacement_presence_and_content_are_validated() {
        assert!(validate_common(ColonReplacement::Custom, None).is_err());
        assert!(validate_common(ColonReplacement::Smart, Some("-")).is_err());
        assert!(validate_common(ColonReplacement::Custom, Some("")).is_err());
        assert!(validate_common(ColonReplacement::Custom, Some(":")).is_err());
        assert!(validate_common(ColonReplacement::Custom, Some("/")).is_err());
        assert!(validate_common(ColonReplacement::Custom, Some(&"x".repeat(17))).is_err());
        assert!(validate_common(ColonReplacement::Custom, Some("~")).is_ok());
        assert!(validate_common(ColonReplacement::Smart, None).is_ok());
    }
    #[test]
    fn multi_episode_style_bounds() {
        assert!(validate_multi_episode_style(None).is_ok());
        assert!(validate_multi_episode_style(Some(0)).is_ok());
        assert!(validate_multi_episode_style(Some(5)).is_ok());
        assert!(validate_multi_episode_style(Some(6)).is_err());
        assert!(validate_multi_episode_style(Some(-1)).is_err());
    }
    #[test]
    fn cross_domain_and_unknown_tokens_are_rejected_with_distinct_codes() {
        let unknown = template_error(
            TemplateField::StandardEpisode,
            render::TemplateError::UnknownToken("{Foo}".into()),
        );
        assert_eq!(unknown.code, "unknown_naming_token");
        assert!(unknown.message.contains("{Foo}"));
        // Messages use the label displayed by the form.
        assert!(unknown.message.contains("Standard episode format"));
        let cross = template_error(
            TemplateField::StandardEpisode,
            render::TemplateError::WrongDomain("{Movie Title}".into()),
        );
        assert_eq!(cross.code, "cross_domain_naming_token");
        assert!(cross.message.contains("{Movie Title}"));
    }
}
