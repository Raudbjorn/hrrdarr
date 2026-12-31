//! Import a complete naming singleton only over migration-owned defaults.
use super::*;
use crate::naming::{self as native, ColonReplacement, MovieNamingUpdate, TvNamingUpdate};

const TABLE: &str = "NamingConfig";

pub(super) enum Naming {
    Tv(TvNamingUpdate),
    Movies(MovieNamingUpdate),
}

pub(super) fn read(
    source: &Source,
    app: Application,
    unsupported: &mut Vec<Unsupported>,
) -> Option<Naming> {
    let table = source.tables.get(TABLE)?;
    unsupported.retain(|u| u.table != TABLE);
    let fields: &[&str] = match app {
        Application::Sonarr => &[
            "RenameEpisodes",
            "CustomColonReplacementFormat",
            "MultiEpisodeStyle",
            "StandardEpisodeFormat",
            "DailyEpisodeFormat",
            "AnimeEpisodeFormat",
            "SeriesFolderFormat",
            "SeasonFolderFormat",
            "SpecialsFolderFormat",
        ],
        Application::Radarr => &["RenameMovies", "StandardMovieFormat", "MovieFolderFormat"],
    };
    let unknown: Vec<_> = table
        .columns
        .iter()
        .filter(|c| {
            !["Id", "ReplaceIllegalCharacters", "ColonReplacementFormat"].contains(&c.as_str())
                && !fields.contains(&c.as_str())
        })
        .cloned()
        .collect();
    if !unknown.is_empty() {
        unsupported.push(Unsupported {
            table: TABLE.into(),
            rows: table.rows.len(),
            columns: unknown,
        });
        return None;
    }
    let plan = match table.rows.as_slice() {
        [] => return None,
        [row] => convert(row, app),
        _ => None,
    };
    if plan.is_none() {
        unsupported.push(Unsupported {
            table: TABLE.into(),
            rows: table.rows.len(),
            columns: vec!["unsupported naming settings".into()],
        });
    }
    plan
}

fn convert(row: &Record, app: Application) -> Option<Naming> {
    positive(row, "Id").ok()?;
    let replace_illegal_characters = boolean(row, "ReplaceIllegalCharacters").ok()? == 1;
    let colon_replacement = match integer(row, "ColonReplacementFormat").ok()? {
        0 => ColonReplacement::Delete,
        1 => ColonReplacement::Dash,
        2 => ColonReplacement::SpaceDash,
        3 => ColonReplacement::SpaceDashSpace,
        4 => ColonReplacement::Smart,
        5 if matches!(app, Application::Sonarr) => ColonReplacement::Custom,
        _ => return None,
    };
    let format = |key| text(row, key).ok().map(str::to_owned);
    match app {
        Application::Sonarr => {
            let custom = match row.get("CustomColonReplacementFormat")? {
                Value::Text(s) if s.is_empty() => None,
                Value::Text(s) => Some(s.clone()),
                _ => return None,
            };
            let input = TvNamingUpdate {
                revision: 3,
                rename_enabled: boolean(row, "RenameEpisodes").ok()? == 1,
                replace_illegal_characters,
                colon_replacement,
                custom_colon_replacement: custom,
                multi_episode_style: Some(integer(row, "MultiEpisodeStyle").ok()?),
                standard_episode_format: Some(format("StandardEpisodeFormat")?),
                daily_episode_format: Some(format("DailyEpisodeFormat")?),
                anime_episode_format: Some(format("AnimeEpisodeFormat")?),
                series_folder_format: Some(format("SeriesFolderFormat")?),
                season_folder_format: Some(format("SeasonFolderFormat")?),
                specials_folder_format: Some(format("SpecialsFolderFormat")?),
            };
            native::validate_tv(&input).ok()?;
            Some(Naming::Tv(input))
        }
        Application::Radarr => {
            let input = MovieNamingUpdate {
                revision: 1,
                rename_enabled: boolean(row, "RenameMovies").ok()? == 1,
                replace_illegal_characters,
                colon_replacement,
                custom_colon_replacement: None,
                standard_movie_format: Some(format("StandardMovieFormat")?),
                movie_folder_format: Some(format("MovieFolderFormat")?),
            };
            native::validate_movies(&input).ok()?;
            Some(Naming::Movies(input))
        }
    }
}

pub(super) async fn write(c: &Connection, plan: Option<Naming>, report: &mut Report) -> Result<()> {
    let read_error = |_| ImportError("naming destination read failed");
    let update_error = |_| ImportError("naming destination update failed");
    match plan {
        None => return Ok(()),
        Some(Naming::Tv(input)) => {
            let current = native::current_tv(c).await.map_err(read_error)?;
            if current.rename_enabled == input.rename_enabled
                && current.replace_illegal_characters == input.replace_illegal_characters
                && current.colon_replacement == input.colon_replacement
                && current.custom_colon_replacement == input.custom_colon_replacement
                && current.multi_episode_style == input.multi_episode_style
                && current.standard_episode_format == input.standard_episode_format
                && current.daily_episode_format == input.daily_episode_format
                && current.anime_episode_format == input.anime_episode_format
                && current.series_folder_format == input.series_folder_format
                && current.season_folder_format == input.season_folder_format
                && current.specials_folder_format == input.specials_folder_format
            {
                report.duplicates += 1;
                return Ok(());
            }
            // Older user saves can also be at revision 3. Match the complete 0238/0257 seed.
            if current.revision != input.revision
                || current.rename_enabled
                || !current.replace_illegal_characters
                || current.colon_replacement != ColonReplacement::Smart
                || current.series_folder_format.is_some()
                || current.multi_episode_style != Some(5)
                || current.standard_episode_format.as_deref()
                    != Some(
                        "{Series Title} - S{season:00}E{episode:00} - {Episode Title} [{Quality Title}]",
                    )
                || current.anime_episode_format != current.standard_episode_format
                || current.daily_episode_format.as_deref()
                    != Some("{Series Title} - {Air-Date} - {Episode Title} [{Quality Title}]")
                || current.season_folder_format.as_deref() != Some("Season {season}")
                || current.specials_folder_format.as_deref() != Some("Specials")
            {
                report.conflicts += 1;
                return Ok(());
            }
            native::save_tv(c, input).await.map_err(update_error)?;
        }
        Some(Naming::Movies(input)) => {
            let current = native::current_movies(c).await.map_err(read_error)?;
            if current.rename_enabled == input.rename_enabled
                && current.replace_illegal_characters == input.replace_illegal_characters
                && current.colon_replacement == input.colon_replacement
                && current.standard_movie_format == input.standard_movie_format
                && current.movie_folder_format == input.movie_folder_format
            {
                report.duplicates += 1;
                return Ok(());
            }
            // 0029 seeds movies at revision 1; every save advances the revision.
            if current.revision != input.revision {
                report.conflicts += 1;
                return Ok(());
            }
            native::save_movies(c, input).await.map_err(update_error)?;
        }
    }
    report.metadata_backfilled += 1;
    Ok(())
}
