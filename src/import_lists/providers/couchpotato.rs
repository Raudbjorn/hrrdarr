//! CouchPotato movie.list reports wanted movies and individual release states.
use super::*;

pub fn implementation() -> Implementation {
    Implementation {
        name: "couchpotato",
        label: "CouchPotato",
        description: "Wanted movies from a CouchPotato peer, excluding completed releases.",
        domains: &[MediaDomain::Movies],
        default_interval_minutes: 30,
        min_interval_minutes: 30,
        discontinued: None,
        fields: || {
            vec![
                field(
                    "link",
                    "Server URL",
                    FieldKind::Url,
                    "Origin without a port or path",
                )
                .required()
                .max_length(2048)
                .with_default(text_default("http://localhost")),
                field("port", "Port", FieldKind::Number, "CouchPotato HTTP port")
                    .range(1, 65535)
                    .with_default(SettingValue::Int(5050)),
                field(
                    "url_base",
                    "URL base",
                    FieldKind::Text,
                    "Optional path prefix",
                )
                .max_length(512),
                field("api_key", "API key", FieldKind::Text, "CouchPotato API key")
                    .required()
                    .secret(),
                field(
                    "only_active",
                    "Only wanted",
                    FieldKind::Boolean,
                    "Restrict to active movies",
                )
                .with_default(SettingValue::Bool(true)),
            ]
        },
    }
}

pub async fn fetch(transport: &Transport, list: &ListRuntime) -> Fetched {
    let mut url =
        url::Url::parse(list.need_text("link")?).map_err(|_| FetchError::InvalidSettings)?;
    if url.path() != "/"
        || url.port().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(FetchError::InvalidSettings);
    }
    let port =
        u16::try_from(list.int("port").unwrap_or(5050)).map_err(|_| FetchError::InvalidSettings)?;
    if port == 0 {
        return Err(FetchError::InvalidSettings);
    }
    url.set_port(Some(port))
        .map_err(|_| FetchError::InvalidSettings)?;
    let key = list.need_secret("api_key")?;
    if !key
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return Err(FetchError::InvalidSettings);
    }
    {
        let mut parts = url
            .path_segments_mut()
            .map_err(|_| FetchError::InvalidSettings)?;
        for part in list
            .text("url_base")
            .unwrap_or("")
            .split('/')
            .filter(|s| !s.is_empty())
        {
            if matches!(part, "." | "..") || part.contains(['?', '#', '\\']) {
                return Err(FetchError::InvalidSettings);
            }
            parts.push(part);
        }
        parts.extend(["api", key, "movie.list", ""]);
    }
    if list.flag("only_active") {
        url.set_query(Some("status=active"))
    }
    let doc = get_json(transport, url.to_string(), &[]).await?;
    let rows = doc["movies"]
        .as_array()
        .ok_or(FetchError::InvalidResponse)?;
    if rows.len() > MAX_ITEMS {
        return Err(FetchError::ResourceLimit);
    }
    if doc["success"] == false || doc["total"].as_u64() != Some(rows.len() as u64) {
        return Err(FetchError::InvalidResponse);
    }
    let mut items = Vec::new();
    for row in rows {
        if row["type"] != "movie" {
            continue;
        }
        let releases = row["releases"]
            .as_array()
            .ok_or(FetchError::InvalidResponse)?;
        if releases
            .iter()
            .any(|r| matches!(r["status"].as_str(), Some("done" | "seeding")))
        {
            continue;
        }
        let info = &row["info"];
        let tmdb_id = match info.get("tmdb_id") {
            Some(v) if v == 0 || v == "0" => None,
            value => id_of(value)?,
        };
        let imdb_id = imdb_of(info.get("imdb"))?;
        if tmdb_id.is_none() && imdb_id.is_none() {
            return Err(FetchError::InvalidResponse);
        }
        items.push(ListItem {
            tmdb_id,
            imdb_id,
            title: title_of(row.get("title")),
            ..Default::default()
        });
    }
    finish(list.media, items)
}
