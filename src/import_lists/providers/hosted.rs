//! Radarr-hosted lists publish movie resources identified by TMDb ID.
use super::*;

pub fn imdb() -> Implementation {
    Implementation {
        name: "imdb_hosted",
        label: "IMDb watchlist and charts",
        description: "Public IMDb watchlist or chart through Radarr metadata.",
        domains: &[MediaDomain::Movies],
        default_interval_minutes: 720,
        min_interval_minutes: 720,
        fields: || {
            vec![
                field(
                    "list_id",
                    "List ID",
                    FieldKind::Text,
                    "popular, top250 or ur followed by digits",
                )
                .required()
                .max_length(22),
            ]
        },
        discontinued: None,
    }
}
pub fn stevenlu() -> Implementation {
    Implementation {
        name: "stevenlu_hosted",
        label: "StevenLu rated movies",
        description: "Standard or score-filtered StevenLu chart through Radarr metadata.",
        fields: || {
            vec![
                field("source", "Rating source", FieldKind::Number, "")
                    .range(0, 3)
                    .options(&[
                        ("0", "Standard"),
                        ("1", "IMDb"),
                        ("2", "Metacritic"),
                        ("3", "Rotten Tomatoes"),
                    ])
                    .with_default(SettingValue::Int(0)),
                field(
                    "min_score",
                    "Minimum score",
                    FieldKind::Number,
                    "5 to 8, ignored for standard",
                )
                .range(5, 8)
                .with_default(SettingValue::Int(5)),
            ]
        },
        ..imdb()
    }
}

pub fn valid_id(id: &str) -> bool {
    matches!(id, "popular" | "top250")
        || id.strip_prefix("ur").is_some_and(|digits| {
            (1..=20).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit())
        })
}

pub async fn fetch(transport: &Transport, list: &ListRuntime) -> Fetched {
    let path = match list.implementation.as_str() {
        "imdb_hosted" => {
            let id = list.need_text("list_id")?;
            if !valid_id(id) {
                return Err(FetchError::InvalidSettings);
            }
            format!("imdb/{id}")
        }
        "stevenlu_hosted" => {
            let score = list.int("min_score").unwrap_or(5);
            if !(5..=8).contains(&score) {
                return Err(FetchError::InvalidSettings);
            }
            match list.int("source").unwrap_or(0) {
                0 => "stevenlu".into(),
                1 => format!("stevenlu/imdb/{score}"),
                2 => format!("stevenlu/metacritic/{}", score * 10),
                3 => format!("stevenlu/rottentomatoes/{}", score * 10),
                _ => return Err(FetchError::InvalidSettings),
            }
        }
        _ => return Err(FetchError::InvalidSettings),
    };
    let doc = get_json(
        transport,
        format!("https://api.radarr.video/v1/list/{path}"),
        &[],
    )
    .await?;
    let rows = doc.as_array().ok_or(FetchError::InvalidResponse)?;
    if rows.len() > MAX_ITEMS {
        return Err(FetchError::ResourceLimit);
    }
    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        let id = id_of(row.get("tmdbId").or_else(|| row.get("TmdbId")))?
            .ok_or(FetchError::InvalidResponse)?;
        // The list title is also the input to the permanent movie folder.
        // A chart position can belong to a different movie on the next sync.
        let title = title_of(row.get("title").or_else(|| row.get("Title")));
        let (title, year) = if title.is_empty() {
            (format!("TMDb {id}"), None)
        } else {
            (title, year_of(row.get("year").or_else(|| row.get("Year")))?)
        };
        items.push(ListItem {
            title,
            year,
            tmdb_id: Some(id),
            ..Default::default()
        });
    }
    finish(list.media, items)
}
