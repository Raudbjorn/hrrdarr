//! Read-only native parser diagnostics, without filesystem access or remote lookup.
use super::*;
use crate::qualities;
use crate::search::parser::{self, Numbering, ParsedRelease};

pub(in crate::v3) async fn read(State(app): State<Application>, raw: RawQuery) -> Result {
    let mut query = Selectors::new(raw)?;
    let title = match (query.single("title")?, query.single("path")?) {
        (Some(title), None) => title,
        (None, Some(path)) if app.is_tv() && !path.chars().any(char::is_control) => {
            let leaf = path.rsplit(['/', '\\']).next().ok_or_else(invalid)?;
            match leaf.rsplit_once('.') {
                Some((stem, ext))
                    if matches!(
                        ext.to_ascii_lowercase().as_str(),
                        "mkv" | "mp4" | "avi" | "m4v" | "mov" | "ts" | "webm"
                    ) =>
                {
                    stem.to_owned()
                }
                _ => leaf.to_owned(),
            }
        }
        _ => return Err(invalid()),
    };
    query.finish()?;
    if title.trim().is_empty() || title.len() > 1024 || title.chars().any(char::is_control) {
        return Err(invalid());
    }
    let diagnostics = Diagnostics::load(&app).await?;
    Ok(Json(diagnostics.title(&app, title).await?))
}

/// What matching a release title needs from the library, read once for any number of titles.
pub(super) struct Diagnostics {
    titles: crate::parse::Titles,
    qualities: Vec<qualities::Definition>,
}
impl Diagnostics {
    pub(super) async fn load(app: &Application) -> Result<Self> {
        let titles = crate::parse::Titles::load(&app.db, app.is_tv())
            .await
            .map_err(Failure::native)?;
        let c = app.db.connect().await?;
        let qualities = qualities::fetch(&c, app.media(), false)
            .await
            .map_err(|_| unavailable())?;
        Ok(Self { titles, qualities })
    }
    pub(super) async fn title(&self, app: &Application, title: String) -> Result<Value> {
        let mut result = json!({"title":title});
        let (languages, formats, score);
        if app.is_tv() {
            let matched = self
                .titles
                .tv(title.clone())
                .await
                .map_err(Failure::native)?;
            (languages, formats, score) = (
                matched.languages,
                matched.custom_formats,
                matched.custom_format_score,
            );
            if let Some(parsed) = matched.parsed {
                let mut info = json!({"releaseTitle":title,"seriesTitle":parsed.title});
                if let Some(group) = parser::release_group(&title, true) {
                    info["releaseGroup"] = json!(group);
                }
                if let Some(hash) = parser::release_hash(&title) {
                    info["releaseHash"] = json!(hash);
                }
                quality_info(&self.qualities, &parsed, &mut info);
                episode_numbers(&mut info, parsed.numbering)?;
                result["parsedEpisodeInfo"] = info;
            }
            if let Some(series) = matched.series {
                let id = wire_id(series.id)?;
                result["series"] = json!({"id":id,"title":series.title});
                let mut episodes = vec![];
                for e in matched.episodes {
                    episodes.push(json!({"id":wire_id(e.id)?,"seriesId":id,"seasonNumber":wire_id(e.season)?,"episodeNumber":wire_id(e.number)?}));
                }
                result["episodes"] = json!(episodes);
            }
        } else {
            let matched = self
                .titles
                .movie(title.clone())
                .await
                .map_err(Failure::native)?;
            (languages, formats, score) = (
                matched.languages,
                matched.custom_formats,
                matched.custom_format_score,
            );
            if let Some(parsed) = matched.parsed {
                let mut info = json!({"releaseTitle":title,"movieTitle":parsed.title,"movieTitles":[parsed.title],"primaryMovieTitle":parsed.title,"year":parsed.year,"edition":parsed.edition});
                if let Some(imdb_id) = &parsed.imdb_id {
                    info["imdbId"] = json!(imdb_id);
                }
                if let Some(tmdb_id) = parsed.tmdb_id {
                    info["tmdbId"] = json!(wire_id(i64::from(tmdb_id))?);
                }
                if let Some(group) = parser::release_group(&title, false) {
                    info["releaseGroup"] = json!(group);
                }
                quality_info(&self.qualities, &parsed, &mut info);
                result["parsedMovieInfo"] = info;
            }
            if let Some(movie) = matched.movie {
                result["movie"] =
                    json!({"id":wire_id(movie.id)?,"title":movie.title,"year":movie.year});
            }
        }
        let mut resources = Vec::with_capacity(languages.len());
        for name in languages {
            let id = crate::languages::language_id(app.domain, &name).ok_or_else(unavailable)?;
            resources.push(json!({"id":id,"name":name}));
        }
        result["languages"] = Value::Array(resources);
        let mut matched_formats = Vec::with_capacity(formats.len());
        for format in formats {
            matched_formats.push(json!({"id":wire_id(format.id)?,"name":format.name}));
        }
        result["customFormats"] = Value::Array(matched_formats);
        result["customFormatScore"] = json!(score);
        Ok(result)
    }
}

fn quality_info(catalog: &[qualities::Definition], parsed: &ParsedRelease, info: &mut Value) {
    let Some(name) = &parsed.quality_name else {
        return;
    };
    if let Some(definition) = catalog
        .iter()
        .find(|entry| entry.quality.name.eq_ignore_ascii_case(name))
    {
        let mut model = json!({"quality":definition.quality});
        if let Some(rev) = &parsed.revision {
            model["revision"] =
                json!({"version":rev.version,"real":rev.real,"isRepack":rev.is_repack});
        }
        info["quality"] = model;
    }
}

pub(in crate::v3) fn episode_numbers(info: &mut Value, numbering: Option<Numbering>) -> Result<()> {
    match numbering {
        Some(Numbering::Episodes { season, episodes }) => {
            info["seasonNumber"] = json!(wire_id(season)?);
            info["seasonNumbers"] = json!([wire_id(season)?]);
            info["episodeNumbers"] = json!(
                episodes
                    .iter()
                    .copied()
                    .map(wire_id)
                    .collect::<Result<Vec<_>>>()?
            );
            info["releaseType"] = json!(if episodes.len() > 1 {
                "multiEpisode"
            } else {
                "singleEpisode"
            });
            info["fullSeason"] = json!(false);
        }
        Some(Numbering::SplitEpisode {
            season,
            episode,
            part,
        }) => {
            info["seasonNumber"] = json!(wire_id(season)?);
            info["seasonNumbers"] = json!([wire_id(season)?]);
            info["episodeNumbers"] = json!([wire_id(episode)?]);
            info["isSplitEpisode"] = json!(true);
            info["splitPart"] = json!(part);
            info["releaseType"] = json!("singleEpisode");
            info["fullSeason"] = json!(false);
        }
        Some(Numbering::Season { season }) => {
            info["seasonNumber"] = json!(wire_id(season)?);
            info["seasonNumbers"] = json!([wire_id(season)?]);
            info["fullSeason"] = json!(true);
            info["releaseType"] = json!("seasonPack");
        }
        Some(Numbering::PartialSeason { season, part }) => {
            info["seasonNumber"] = json!(wire_id(season)?);
            info["seasonNumbers"] = json!([wire_id(season)?]);
            info["seasonPart"] = json!(wire_id(part)?);
            info["isPartialSeason"] = json!(true);
            info["fullSeason"] = json!(false);
            info["releaseType"] = json!("seasonPack");
        }
        Some(Numbering::MultiSeason {
            seasons,
            is_multi_season,
        }) => {
            let wire_seasons = seasons
                .iter()
                .copied()
                .map(wire_id)
                .collect::<Result<Vec<_>>>()?;
            if let Some(&first) = wire_seasons.first() {
                info["seasonNumber"] = json!(first);
            }
            info["seasonNumbers"] = json!(wire_seasons);
            info["isMultiSeason"] = json!(is_multi_season);
            info["fullSeason"] = json!(true);
            info["releaseType"] = json!("seasonPack");
        }
        Some(Numbering::Daily { date, part }) => {
            info["airDate"] = json!(date);
            info["isDaily"] = json!(true);
            if let Some(part) = part {
                info["dailyPart"] = json!(wire_id(part)?);
            }
        }
        Some(Numbering::Absolute {
            episodes,
            special_episode,
        }) => {
            info["absoluteEpisodeNumbers"] = json!(
                episodes
                    .iter()
                    .copied()
                    .map(wire_id)
                    .collect::<Result<Vec<_>>>()?
            );
            info["isAbsoluteNumbering"] = json!(true);
            if let Some(special) = special_episode {
                info["specialAbsoluteEpisodeNumber"] = json!(special);
                info["special"] = json!(true);
            }
            info["releaseType"] = json!(if episodes.len() > 1 {
                "multiEpisode"
            } else {
                "singleEpisode"
            });
        }
        None => {}
    }
    Ok(())
}
