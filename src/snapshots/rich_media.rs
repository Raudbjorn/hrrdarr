//! Rich Series, MovieMetadata, and file metadata field decoders for Sonarr/Radarr snapshots.
use super::*;
use serde_json::Value as Json;

fn opt_bounded_text(
    row: &Record,
    col: &str,
    max: usize,
    reject_controls: bool,
    unsupported: &mut Vec<String>,
) -> Result<Value> {
    match row.get(col) {
        None | Some(Value::Null) => Ok(Value::Null),
        Some(Value::Text(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return Ok(Value::Null);
            }
            let has_bad = s.contains('\0')
                || (reject_controls && s.chars().any(|c| matches!(c as u32, 1..=31 | 127..=159)));
            if s.len() > max || has_bad {
                unsupported.push(col.to_owned());
                return Ok(Value::Null);
            }
            Ok(Value::Text(s.clone()))
        }
        _ => Err(ImportError("invalid source metadata text field")),
    }
}

fn opt_positive_id(row: &Record, col: &str) -> Result<Value> {
    match row.get(col) {
        None | Some(Value::Null) | Some(Value::Integer(0)) => Ok(Value::Null),
        Some(Value::Integer(n)) if (1..=9_007_199_254_740_991).contains(n) => {
            Ok(Value::Integer(*n))
        }
        _ => Err(ImportError("invalid source external metadata id")),
    }
}

fn opt_genres(row: &Record, unsupported: &mut Vec<String>) -> Result<Value> {
    let Some(raw) = row.get("Genres") else {
        return Ok(Value::Null);
    };
    let Value::Text(raw) = raw else {
        if matches!(raw, Value::Null) {
            return Ok(Value::Null);
        }
        return Err(ImportError("invalid source genres field"));
    };
    if raw.trim().is_empty() {
        return Ok(Value::Null);
    }
    let parsed: Json =
        serde_json::from_str(raw).map_err(|_| ImportError("invalid source genres JSON"))?;
    let Some(arr) = parsed.as_array() else {
        unsupported.push("Genres".into());
        return Ok(Value::Null);
    };
    let mut cleaned = Vec::new();
    for item in arr {
        let Some(s) = item.as_str().map(str::trim) else {
            unsupported.push("Genres".into());
            return Ok(Value::Null);
        };
        if s.is_empty() {
            continue;
        }
        if s.len() > 256
            || s.contains('\0')
            || s.chars().any(|c| matches!(c as u32, 1..=31 | 127..=159))
        {
            unsupported.push("Genres".into());
            return Ok(Value::Null);
        }
        cleaned.push(Json::String(s.to_owned()));
    }
    if cleaned.len() > 128 {
        unsupported.push("Genres".into());
        return Ok(Value::Null);
    }
    let encoded = Json::Array(cleaned).to_string();
    if encoded.len() > 65_536 {
        unsupported.push("Genres".into());
        return Ok(Value::Null);
    }
    Ok(Value::Text(encoded))
}

fn opt_language_id(row: &Record, max_id: i64, unsupported: &mut Vec<String>) -> Result<Value> {
    match row.get("OriginalLanguage") {
        None | Some(Value::Null) => Ok(Value::Null),
        Some(Value::Integer(n)) if (0..=max_id).contains(n) => Ok(Value::Integer(*n)),
        Some(Value::Integer(_)) => {
            unsupported.push("OriginalLanguage".into());
            Ok(Value::Null)
        }
        Some(Value::Text(s)) => {
            let v: Json = serde_json::from_str(s)
                .map_err(|_| ImportError("invalid source original language JSON"))?;
            let id = v.as_i64().or_else(|| v.get("id").and_then(Json::as_i64));
            match id {
                Some(n) if (0..=max_id).contains(&n) => Ok(Value::Integer(n)),
                _ => {
                    unsupported.push("OriginalLanguage".into());
                    Ok(Value::Null)
                }
            }
        }
        _ => Err(ImportError("invalid source original language")),
    }
}

fn sanitize_images(row: &Record, unsupported: &mut Vec<String>) -> Result<Value> {
    let Some(raw) = row.get("Images") else {
        return Ok(Value::Null);
    };
    let Value::Text(raw) = raw else {
        if matches!(raw, Value::Null) {
            return Ok(Value::Null);
        }
        return Err(ImportError("invalid source images field"));
    };
    if raw.trim().is_empty() {
        return Ok(Value::Null);
    }
    let parsed: Json =
        serde_json::from_str(raw).map_err(|_| ImportError("invalid source images JSON"))?;
    let Some(arr) = parsed.as_array() else {
        unsupported.push("Images".into());
        return Ok(Value::Null);
    };
    if arr.len() > 32 {
        unsupported.push("Images".into());
        return Ok(Value::Null);
    }
    let mut out = Vec::with_capacity(arr.len());
    for entry in arr {
        let Some(obj) = entry.as_object() else {
            unsupported.push("Images".into());
            return Ok(Value::Null);
        };
        let cover = match obj.get("coverType") {
            Some(Json::String(s))
                if matches!(
                    s.as_str(),
                    "unknown"
                        | "poster"
                        | "banner"
                        | "fanart"
                        | "screenshot"
                        | "headshot"
                        | "clearlogo"
                ) =>
            {
                s.as_str()
            }
            Some(Json::Number(n)) if n.as_u64().is_some_and(|v| v <= 6) => [
                "unknown",
                "poster",
                "banner",
                "fanart",
                "screenshot",
                "headshot",
                "clearlogo",
            ][n.as_u64().unwrap() as usize],
            _ => {
                unsupported.push("Images".into());
                return Ok(Value::Null);
            }
        };
        let mut item = serde_json::json!({"coverType": cover});
        for key in ["url", "remoteUrl"] {
            if let Some(val) = obj.get(key) {
                if !val.is_null()
                    && !val
                        .as_str()
                        .is_some_and(|s| s.len() <= 2048 && !s.chars().any(char::is_control))
                {
                    unsupported.push("Images".into());
                    return Ok(Value::Null);
                }
                item[key] = val.clone();
            }
        }
        out.push(item);
    }
    let encoded = Json::Array(out).to_string();
    if encoded.len() > 65_536 {
        unsupported.push("Images".into());
        return Ok(Value::Null);
    }
    Ok(Value::Text(encoded))
}

fn opt_utc(row: &Record, col: &str, unsupported: &mut Vec<String>) -> Result<Value> {
    match row.get(col) {
        None | Some(Value::Null) => Ok(Value::Null),
        Some(Value::Text(s)) if s.trim().is_empty() => Ok(Value::Null),
        Some(Value::Text(s)) => match history::date(s) {
            Ok(ts) => Ok(Value::Text(ts)),
            Err(_) => {
                unsupported.push(col.to_owned());
                Ok(Value::Null)
            }
        },
        _ => Err(ImportError("invalid source timestamp field")),
    }
}

pub(super) const EXTENDED_SERIES_COLUMNS: &[&str] = &[
    "clean_title",
    "sort_title",
    "title_slug",
    "status",
    "overview",
    "network",
    "air_time",
    "first_aired",
    "certification",
    "imdb_id",
    "tmdb_id",
    "tvmaze_id",
    "tv_rage_id",
    "genres_json",
    "original_language",
    "rating",
    "ratings_votes",
    "actors_json",
    "images_json",
    "last_info_sync",
];

pub(super) const EXTENDED_MOVIE_METADATA_COLUMNS: &[&str] = &[
    "clean_title",
    "sort_title",
    "original_title",
    "status",
    "in_cinemas",
    "digital_release",
    "physical_release",
    "secondary_year",
    "runtime",
    "studio",
    "genres_json",
    "original_language",
    "certification",
    "overview",
    "ratings_json",
    "website",
    "youtube_trailer_id",
    "popularity",
    "last_info_sync",
    "images_json",
];

pub(super) const RICH_SERIES_SOURCE_COLUMNS: &[&str] = &[
    "CleanTitle",
    "SortTitle",
    "TitleSlug",
    "Status",
    "Overview",
    "Network",
    "AirTime",
    "FirstAired",
    "Certification",
    "ImdbId",
    "TmdbId",
    "TvMazeId",
    "TvRageId",
    "Genres",
    "OriginalLanguage",
    "Ratings",
    "Actors",
    "Images",
    "LastInfoSync",
];

pub(super) fn series_rich_fields(
    row: &Record,
    unsupported: &mut Vec<Unsupported>,
) -> Result<Vec<(&'static str, Field)>> {
    let mut fields = Vec::new();
    let mut issues = Vec::new();
    let push = |fields: &mut Vec<(&'static str, Field)>, col: &'static str, v: Value| {
        fields.push((col, Field::Value(v)));
    };
    if row.contains_key("CleanTitle") {
        let v = opt_bounded_text(row, "CleanTitle", 1024, true, &mut issues)?;
        push(&mut fields, "clean_title", v);
    }
    if row.contains_key("SortTitle") {
        let v = opt_bounded_text(row, "SortTitle", 1024, true, &mut issues)?;
        push(&mut fields, "sort_title", v);
    }
    if row.contains_key("TitleSlug") {
        let v = opt_bounded_text(row, "TitleSlug", 1024, true, &mut issues)?;
        push(&mut fields, "title_slug", v);
    }
    if row.contains_key("Status") {
        let status = match row.get("Status") {
            None | Some(Value::Null) => Value::Null,
            Some(Value::Integer(0)) => Value::Text("continuing".into()),
            Some(Value::Integer(1)) => Value::Text("ended".into()),
            Some(Value::Integer(2)) => Value::Text("upcoming".into()),
            Some(Value::Integer(-1 | 3)) => Value::Text("deleted".into()),
            Some(Value::Text(s)) => match s.to_ascii_lowercase().as_str() {
                "continuing" => Value::Text("continuing".into()),
                "ended" => Value::Text("ended".into()),
                "upcoming" => Value::Text("upcoming".into()),
                "deleted" => Value::Text("deleted".into()),
                _ => {
                    issues.push("Status".into());
                    Value::Null
                }
            },
            _ => {
                issues.push("Status".into());
                Value::Null
            }
        };
        push(&mut fields, "status", status);
    }
    if row.contains_key("Overview") {
        let v = opt_bounded_text(row, "Overview", 65_536, false, &mut issues)?;
        push(&mut fields, "overview", v);
    }
    if row.contains_key("Network") {
        let v = opt_bounded_text(row, "Network", 1024, true, &mut issues)?;
        push(&mut fields, "network", v);
    }
    if row.contains_key("AirTime") {
        let v = opt_bounded_text(row, "AirTime", 32, true, &mut issues)?;
        push(&mut fields, "air_time", v);
    }
    if row.contains_key("FirstAired") {
        let v = match row.get("FirstAired") {
            None | Some(Value::Null) => Value::Null,
            Some(Value::Text(s)) if s.trim().is_empty() => Value::Null,
            Some(Value::Text(s)) => {
                let date_part = s.get(..10).unwrap_or(s);
                match crate::episodes::normalize_date(date_part) {
                    Some(d) if !d.starts_with("0000") => Value::Text(d),
                    _ => {
                        issues.push("FirstAired".into());
                        Value::Null
                    }
                }
            }
            _ => return Err(ImportError("invalid series first aired date")),
        };
        push(&mut fields, "first_aired", v);
    }
    if row.contains_key("Certification") {
        let v = opt_bounded_text(row, "Certification", 1024, false, &mut issues)?;
        push(&mut fields, "certification", v);
    }
    if row.contains_key("ImdbId") {
        let v = match row.get("ImdbId") {
            None | Some(Value::Null) => Value::Null,
            Some(Value::Text(s)) if s.trim().is_empty() => Value::Null,
            Some(Value::Text(s)) => {
                let t = s.trim();
                let valid = (9..=12).contains(&t.len())
                    && t.starts_with("tt")
                    && t[2..].bytes().all(|b| b.is_ascii_digit())
                    && t[2..].bytes().any(|b| b != b'0');
                if valid {
                    Value::Text(t.to_owned())
                } else {
                    issues.push("ImdbId".into());
                    Value::Null
                }
            }
            _ => return Err(ImportError("invalid series imdb id")),
        };
        push(&mut fields, "imdb_id", v);
    }
    if row.contains_key("TmdbId") {
        push(&mut fields, "tmdb_id", opt_positive_id(row, "TmdbId")?);
    }
    if row.contains_key("TvMazeId") {
        push(&mut fields, "tvmaze_id", opt_positive_id(row, "TvMazeId")?);
    }
    if row.contains_key("TvRageId") {
        let mut id = opt_positive_id(row, "TvRageId")?;
        if matches!(id, Value::Integer(n) if n > i64::from(i32::MAX)) {
            issues.push("TvRageId".into());
            id = Value::Null;
        }
        push(&mut fields, "tv_rage_id", id);
    }
    if row.contains_key("Genres") {
        let v = opt_genres(row, &mut issues)?;
        push(&mut fields, "genres_json", v);
    }
    if row.contains_key("OriginalLanguage") {
        let v = opt_language_id(row, 53, &mut issues)?;
        push(&mut fields, "original_language", v);
    }
    if row.contains_key("Ratings") {
        let (rating, votes) = series_ratings(row, &mut issues)?;
        push(&mut fields, "rating", rating);
        push(&mut fields, "ratings_votes", votes);
    }
    if row.contains_key("Actors") {
        let v = series_actors(row, &mut issues)?;
        push(&mut fields, "actors_json", v);
    }
    if row.contains_key("Images") {
        let v = sanitize_images(row, &mut issues)?;
        push(&mut fields, "images_json", v);
    }
    if row.contains_key("LastInfoSync") {
        let v = opt_utc(row, "LastInfoSync", &mut issues)?;
        push(&mut fields, "last_info_sync", v);
    }
    if !issues.is_empty() {
        unsupported.push(Unsupported {
            table: "Series".into(),
            rows: 1,
            columns: issues,
        });
    }
    Ok(fields)
}

fn series_ratings(row: &Record, issues: &mut Vec<String>) -> Result<(Value, Value)> {
    let Some(Value::Text(raw)) = row.get("Ratings") else {
        return Ok((Value::Null, Value::Null));
    };
    if raw.trim().is_empty() {
        return Ok((Value::Null, Value::Null));
    }
    let parsed: Json =
        serde_json::from_str(raw).map_err(|_| ImportError("invalid series ratings JSON"))?;
    let Some(obj) = parsed.as_object() else {
        issues.push("Ratings".into());
        return Ok((Value::Null, Value::Null));
    };
    let rating = match obj.get("value").and_then(Json::as_f64) {
        Some(v) if v.is_finite() && (0.0..=10.0).contains(&v) => Value::Real(v),
        None => Value::Null,
        Some(_) => {
            issues.push("Ratings".into());
            Value::Null
        }
    };
    let votes = match obj.get("votes").and_then(Json::as_i64) {
        Some(v) if (0..=9_007_199_254_740_991).contains(&v) => Value::Integer(v),
        None => Value::Null,
        Some(_) => {
            issues.push("Ratings".into());
            Value::Null
        }
    };
    Ok((rating, votes))
}

fn series_actors(row: &Record, issues: &mut Vec<String>) -> Result<Value> {
    let Some(Value::Text(raw)) = row.get("Actors") else {
        return Ok(Value::Null);
    };
    if raw.trim().is_empty() {
        return Ok(Value::Null);
    }
    let parsed: Json =
        serde_json::from_str(raw).map_err(|_| ImportError("invalid series actors JSON"))?;
    let Some(arr) = parsed.as_array() else {
        issues.push("Actors".into());
        return Ok(Value::Null);
    };
    if arr.len() > 500 {
        issues.push("Actors".into());
        return Ok(Value::Null);
    }
    let mut out = Vec::with_capacity(arr.len());
    for actor in arr {
        let (name, character) = if let Some(obj) = actor.as_object() {
            let Some(name) = obj
                .get("name")
                .and_then(Json::as_str)
                .filter(|s| !s.trim().is_empty() && s.len() <= 256 && !s.contains('\0'))
            else {
                issues.push("Actors".into());
                return Ok(Value::Null);
            };
            let character = obj
                .get("character")
                .and_then(Json::as_str)
                .filter(|s| s.len() <= 256 && !s.contains('\0'))
                .unwrap_or("");
            (name, character)
        } else if let Some(pair) = actor.as_array()
            && pair.len() == 2
        {
            let Some(name) = pair[0]
                .as_str()
                .filter(|s| !s.trim().is_empty() && s.len() <= 256 && !s.contains('\0'))
            else {
                issues.push("Actors".into());
                return Ok(Value::Null);
            };
            let character = pair[1]
                .as_str()
                .filter(|s| s.len() <= 256 && !s.contains('\0'))
                .unwrap_or("");
            (name, character)
        } else {
            issues.push("Actors".into());
            return Ok(Value::Null);
        };
        // Match `src/library/refresh.rs` and `src/metadata_consumers/formats.rs` (`Vec<(String, String)>`).
        out.push(serde_json::json!([name, character]));
    }
    let encoded = Json::Array(out).to_string();
    if encoded.len() > 2_097_152 {
        issues.push("Actors".into());
        return Ok(Value::Null);
    }
    Ok(Value::Text(encoded))
}

pub(super) const RICH_MOVIE_METADATA_COLUMNS: &[&str] = &[
    "CleanTitle",
    "SortTitle",
    "OriginalTitle",
    "Status",
    "InCinemas",
    "DigitalRelease",
    "PhysicalRelease",
    "SecondaryYear",
    "Runtime",
    "Studio",
    "Genres",
    "OriginalLanguage",
    "Certification",
    "Overview",
    "Ratings",
    "Website",
    "YouTubeTrailerId",
    "Popularity",
    "LastInfoSync",
    "Images",
];

pub(super) fn movie_metadata_rich_fields(
    row: &Record,
    source_table: &str,
    unsupported: &mut Vec<Unsupported>,
) -> Result<Vec<(&'static str, Field)>> {
    let mut fields = Vec::new();
    let mut issues = Vec::new();
    let push = |fields: &mut Vec<(&'static str, Field)>, col: &'static str, v: Value| {
        fields.push((col, Field::Value(v)));
    };
    if row.contains_key("CleanTitle") {
        let v = opt_bounded_text(row, "CleanTitle", 1024, true, &mut issues)?;
        push(&mut fields, "clean_title", v);
    }
    if row.contains_key("SortTitle") {
        let v = opt_bounded_text(row, "SortTitle", 1024, true, &mut issues)?;
        push(&mut fields, "sort_title", v);
    }
    if row.contains_key("OriginalTitle") {
        let v = opt_bounded_text(row, "OriginalTitle", 1024, false, &mut issues)?;
        push(&mut fields, "original_title", v);
    }
    if row.contains_key("Status") {
        let status = match row.get("Status") {
            None | Some(Value::Null) => Value::Null,
            Some(Value::Integer(-1 | 4)) => Value::Text("deleted".into()),
            Some(Value::Integer(0)) => Value::Text("tba".into()),
            Some(Value::Integer(1)) => Value::Text("announced".into()),
            Some(Value::Integer(2)) => Value::Text("in_cinemas".into()),
            Some(Value::Integer(3)) => Value::Text("released".into()),
            Some(Value::Text(s)) => match s.to_ascii_lowercase().as_str() {
                "tba" => Value::Text("tba".into()),
                "announced" => Value::Text("announced".into()),
                "incinemas" | "in_cinemas" => Value::Text("in_cinemas".into()),
                "released" => Value::Text("released".into()),
                "deleted" => Value::Text("deleted".into()),
                _ => {
                    issues.push("Status".into());
                    Value::Null
                }
            },
            _ => {
                issues.push("Status".into());
                Value::Null
            }
        };
        push(&mut fields, "status", status);
    }
    if row.contains_key("InCinemas") {
        let v = opt_utc(row, "InCinemas", &mut issues)?;
        push(&mut fields, "in_cinemas", v);
    }
    if row.contains_key("DigitalRelease") {
        let v = opt_utc(row, "DigitalRelease", &mut issues)?;
        push(&mut fields, "digital_release", v);
    }
    if row.contains_key("PhysicalRelease") {
        let v = opt_utc(row, "PhysicalRelease", &mut issues)?;
        push(&mut fields, "physical_release", v);
    }
    if row.contains_key("SecondaryYear") {
        let v = match row.get("SecondaryYear") {
            None | Some(Value::Null) | Some(Value::Integer(0)) => Value::Null,
            Some(Value::Integer(n)) if (1..=9999).contains(n) => Value::Integer(*n),
            _ => {
                issues.push("SecondaryYear".into());
                Value::Null
            }
        };
        push(&mut fields, "secondary_year", v);
    }
    if row.contains_key("Runtime") {
        let v = match row.get("Runtime") {
            None | Some(Value::Null) => Value::Null,
            Some(Value::Integer(n)) if (0..=10_080).contains(n) => Value::Integer(*n),
            _ => {
                issues.push("Runtime".into());
                Value::Null
            }
        };
        push(&mut fields, "runtime", v);
    }
    if row.contains_key("Studio") {
        let v = opt_bounded_text(row, "Studio", 1024, true, &mut issues)?;
        push(&mut fields, "studio", v);
    }
    if row.contains_key("Genres") {
        let v = opt_genres(row, &mut issues)?;
        push(&mut fields, "genres_json", v);
    }
    if row.contains_key("OriginalLanguage") {
        let v = opt_language_id(row, 58, &mut issues)?;
        push(&mut fields, "original_language", v);
    }
    if row.contains_key("Certification") {
        let v = opt_bounded_text(row, "Certification", 256, true, &mut issues)?;
        push(&mut fields, "certification", v);
    }
    if row.contains_key("Overview") {
        let v = opt_bounded_text(row, "Overview", 65_536, false, &mut issues)?;
        push(&mut fields, "overview", v);
    }
    if row.contains_key("Ratings") {
        let v = movie_ratings(row, &mut issues)?;
        push(&mut fields, "ratings_json", v);
    }
    if row.contains_key("Website") {
        let v = opt_bounded_text(row, "Website", 2048, true, &mut issues)?;
        push(&mut fields, "website", v);
    }
    if row.contains_key("YouTubeTrailerId") {
        let v = opt_bounded_text(row, "YouTubeTrailerId", 128, true, &mut issues)?;
        push(&mut fields, "youtube_trailer_id", v);
    }
    if row.contains_key("Popularity") {
        let v = match row.get("Popularity") {
            None | Some(Value::Null) => Value::Null,
            Some(Value::Real(n)) if (0.0..=1_000_000_000_000.0).contains(n) => Value::Real(*n),
            Some(Value::Integer(n)) if (0..=1_000_000_000_000).contains(n) => {
                Value::Real(*n as f64)
            }
            _ => {
                issues.push("Popularity".into());
                Value::Null
            }
        };
        push(&mut fields, "popularity", v);
    }
    if row.contains_key("LastInfoSync") {
        let v = opt_utc(row, "LastInfoSync", &mut issues)?;
        push(&mut fields, "last_info_sync", v);
    }
    if row.contains_key("Images") {
        let v = sanitize_images(row, &mut issues)?;
        push(&mut fields, "images_json", v);
    }
    if !issues.is_empty() {
        unsupported.push(Unsupported {
            table: source_table.into(),
            rows: 1,
            columns: issues,
        });
    }
    Ok(fields)
}

fn movie_ratings(row: &Record, issues: &mut Vec<String>) -> Result<Value> {
    let Some(Value::Text(raw)) = row.get("Ratings") else {
        return Ok(Value::Null);
    };
    if raw.trim().is_empty() {
        return Ok(Value::Null);
    }
    let parsed: Json =
        serde_json::from_str(raw).map_err(|_| ImportError("invalid movie ratings JSON"))?;
    let mut ratings = Vec::new();
    match &parsed {
        Json::Object(map) => {
            for (source, entry) in map {
                let Some(obj) = entry.as_object() else {
                    continue;
                };
                if let (Some(value), Some(votes)) = (
                    obj.get("value").and_then(Json::as_f64),
                    obj.get("votes").and_then(Json::as_i64),
                ) && value.is_finite()
                    && value >= 0.0
                    && votes >= 0
                {
                    let mut item = serde_json::json!({
                        "source": source,
                        "value": value,
                        "votes": votes,
                    });
                    if let Some(t) = obj.get("type").and_then(Json::as_str) {
                        item["type"] = Json::String(t.to_owned());
                    }
                    ratings.push(item);
                }
            }
        }
        Json::Array(arr) => {
            for entry in arr {
                let Some(obj) = entry.as_object() else {
                    continue;
                };
                if let (Some(source), Some(value), Some(votes)) = (
                    obj.get("source").and_then(Json::as_str),
                    obj.get("value").and_then(Json::as_f64),
                    obj.get("votes").and_then(Json::as_i64),
                ) && value.is_finite()
                    && value >= 0.0
                    && votes >= 0
                {
                    let mut item = serde_json::json!({
                        "source": source,
                        "value": value,
                        "votes": votes,
                    });
                    if let Some(t) = obj.get("type").and_then(Json::as_str) {
                        item["type"] = Json::String(t.to_owned());
                    }
                    ratings.push(item);
                }
            }
        }
        _ => {
            issues.push("Ratings".into());
            return Ok(Value::Null);
        }
    }
    if ratings.is_empty() {
        return Ok(Value::Null);
    }
    if ratings.len() > 16 {
        ratings.truncate(16);
    }
    let encoded = Json::Array(ratings).to_string();
    if encoded.len() > 8192 {
        issues.push("Ratings".into());
        return Ok(Value::Null);
    }
    Ok(Value::Text(encoded))
}

pub(super) fn release_hash(raw: &Value) -> Result<Value> {
    match raw {
        Value::Null => Ok(Value::Null),
        Value::Text(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return Ok(Value::Null);
            }
            if trimmed.len() > 128 || trimmed.chars().any(char::is_control) {
                return Err(ImportError("invalid source release hash"));
            }
            Ok(Value::Text(trimmed.to_owned()))
        }
        _ => Err(ImportError("invalid source release hash type")),
    }
}
