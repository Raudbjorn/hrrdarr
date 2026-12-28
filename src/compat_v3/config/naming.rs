//! Scoped conversion only. Native policy and examples use the same validators
//! and renderer as the settings editor, including multi-episode examples.
use super::*;
use crate::naming::{self as native, ColonReplacement as Colon};
use axum::extract::{Query, rejection::QueryRejection};

pub(super) const COLON: [(Colon, &str); 6] = [
    (Colon::Delete, "delete"),
    (Colon::Dash, "dash"),
    (Colon::SpaceDash, "spaceDash"),
    (Colon::SpaceDashSpace, "spaceDashSpace"),
    (Colon::Smart, "smart"),
    (Colon::Custom, "custom"),
];

pub(super) async fn settings(
    State(app): State<Application>,
    path: Option<Path<String>>,
    query: RawQuery,
) -> Result {
    no_arguments(query)?;
    if let Some(Path(raw)) = path {
        parse_id(&raw)?;
    }
    let item = if app.is_tv() {
        let s = native::tv_config(app.db).await.map_err(Failure::native)?;
        let colon = COLON
            .iter()
            .position(|(c, _)| *c == s.colon_replacement)
            .ok_or_else(unavailable)?;
        json!({"id":1,"renameEpisodes":s.rename_enabled,"replaceIllegalCharacters":s.replace_illegal_characters,
             "colonReplacementFormat":colon,"customColonReplacementFormat":s.custom_colon_replacement,
             "standardEpisodeFormat":s.standard_episode_format,"dailyEpisodeFormat":s.daily_episode_format,
             "animeEpisodeFormat":s.anime_episode_format,"seriesFolderFormat":s.series_folder_format,
             "seasonFolderFormat":s.season_folder_format,"specialsFolderFormat":s.specials_folder_format,
             "multiEpisodeStyle":s.multi_episode_style})
    } else {
        let s = native::movie_config(app.db)
            .await
            .map_err(Failure::native)?;
        let colon = COLON
            .iter()
            .find(|(c, _)| *c == s.colon_replacement && *c != Colon::Custom)
            .ok_or_else(unavailable)?
            .1;
        json!({"id":1,"renameMovies":s.rename_enabled,"replaceIllegalCharacters":s.replace_illegal_characters,
            "colonReplacementFormat":colon,"standardMovieFormat":s.standard_movie_format,"movieFolderFormat":s.movie_folder_format})
    };
    Ok(Json(item))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ExampleQuery {
    id: Option<i32>,
    resource_name: Option<String>,
    rename_episodes: Option<bool>,
    rename_movies: Option<bool>,
    replace_illegal_characters: Option<bool>,
    colon_replacement_format: Option<String>,
    custom_colon_replacement_format: Option<String>,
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
pub(super) async fn examples(
    State(app): State<Application>,
    query: std::result::Result<Query<ExampleQuery>, QueryRejection>,
) -> Result {
    let Query(q) = query.map_err(Failure::query)?;
    if q.id.is_some_and(|id| !(0..=1).contains(&id))
        || q.resource_name.as_ref().is_some_and(|s| s.len() > 256)
    {
        return Err(invalid());
    }
    let output = if app.is_tv() {
        if q.rename_movies.is_some()
            || q.movie_folder_format.is_some()
            || q.standard_movie_format.is_some()
        {
            return Err(invalid());
        }
        let colon = q
            .colon_replacement_format
            .map(|s| {
                s.parse::<usize>()
                    .ok()
                    .and_then(|i| COLON.get(i))
                    .map(|v| v.0)
                    .ok_or_else(invalid)
            })
            .transpose()?;
        let rendered = native::tv_samples(
            app.db,
            native::TvNamingExamplesQuery {
                rename_enabled: q.rename_episodes,
                replace_illegal_characters: q.replace_illegal_characters,
                colon_replacement: colon,
                custom_colon_replacement: q.custom_colon_replacement_format,
                standard_episode_format: q.standard_episode_format,
                daily_episode_format: q.daily_episode_format,
                anime_episode_format: q.anime_episode_format,
                series_folder_format: q.series_folder_format,
                season_folder_format: q.season_folder_format,
                specials_folder_format: q.specials_folder_format,
                multi_episode_style: q.multi_episode_style,
                multi_episode_draft: None,
            },
        )
        .await
        .map_err(Failure::native)?;
        let multi = |field: &str| {
            rendered
                .multi_episode_examples
                .iter()
                .find(|e| e.contiguous && e.field == field)
                .and_then(|e| e.filename.as_deref())
        };
        json!({"singleEpisodeExample":rendered.standard_episode_format,"multiEpisodeExample":multi("standard_episode_format"),
            "dailyEpisodeExample":rendered.daily_episode_format,"animeEpisodeExample":rendered.anime_episode_format,
            "animeMultiEpisodeExample":multi("anime_episode_format"),"seriesFolderExample":rendered.series_folder_format,
            "seasonFolderExample":rendered.season_folder_format,"specialsFolderExample":rendered.specials_folder_format})
    } else {
        if q.rename_episodes.is_some()
            || q.custom_colon_replacement_format.is_some()
            || q.standard_episode_format.is_some()
            || q.daily_episode_format.is_some()
            || q.anime_episode_format.is_some()
            || q.series_folder_format.is_some()
            || q.season_folder_format.is_some()
            || q.specials_folder_format.is_some()
            || q.multi_episode_style.is_some()
        {
            return Err(invalid());
        }
        let colon = q
            .colon_replacement_format
            .map(|s| {
                COLON
                    .iter()
                    .find(|(c, wire)| *c != Colon::Custom && *wire == s)
                    .map(|v| v.0)
                    .ok_or_else(invalid)
            })
            .transpose()?;
        let rendered = native::movie_samples(
            app.db,
            native::MovieNamingExamplesQuery {
                rename_enabled: q.rename_movies,
                replace_illegal_characters: q.replace_illegal_characters,
                colon_replacement: colon,
                custom_colon_replacement: None,
                standard_movie_format: q.standard_movie_format,
                movie_folder_format: q.movie_folder_format,
            },
        )
        .await
        .map_err(Failure::native)?;
        json!({"movieExample":rendered.standard_movie_format,"movieFolderExample":rendered.movie_folder_format})
    };
    Ok(Json(output))
}
