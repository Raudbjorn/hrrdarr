use super::*;

const OPTIONS: &[&str] = &[
    "overview",
    "rating",
    "genres",
    "quality",
    "video_codec",
    "audio_codec",
    "release_group",
    "size",
    "languages",
    "subtitles",
    "links",
    "release",
    "custom_formats",
    "custom_format_score",
    "indexer",
    "poster",
    "fanart",
];

pub(super) fn fields() -> Vec<Field> {
    let selection = |name, label| {
        let mut field = Field::text(name, label);
        field.options = OPTIONS.to_vec();
        field
    };
    vec![
        Field::secret_url("webhook_url", "Webhook URL")
            .required()
            .help("Channel webhook; treated as a secret."),
        Field::text("username", "Username").default_text("hrrdarr"),
        Field::url("avatar_url", "Avatar URL"),
        Field::text("author", "Embed author").max_length(256),
        selection("grab_fields", "Grab fields"),
        selection("import_fields", "Import fields"),
        selection("manual_interaction_fields", "Manual interaction fields"),
    ]
}

fn display(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Array(values) => values
            .iter()
            .map(display)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(", "),
        Value::Object(_) => display(&value["name"]),
        _ => String::new(),
    }
}

fn field(m: &Message, key: &str) -> Option<(&'static str, String)> {
    let owner = metadata::owner(m);
    let file = &m.json[if m.domain == MediaDomain::Tv {
        "episodeFile"
    } else {
        "movieFile"
    }];
    let info = &file["mediaInfo"];
    let release = &m.json["release"];
    let formats = &m.json["customFormatInfo"];
    let detail = |name: &str| file.get(name).unwrap_or(&release[name]);
    let (name, value) = match key {
        "overview" => (
            "Overview",
            owner
                .get("overview")
                .unwrap_or(&m.json["episodes"][0]["overview"]),
        ),
        "rating" => ("Rating", &owner["rating"]),
        "genres" => ("Genres", &owner["genres"]),
        "quality" => ("Quality", detail("quality")),
        "video_codec" => ("Video codec", &info["videoCodec"]),
        "audio_codec" => ("Audio codec", &info["audioCodec"]),
        "release_group" => ("Release group", detail("releaseGroup")),
        "size" => {
            return detail("size")
                .as_u64()
                .filter(|v| *v > 0)
                .map(|v| ("Size", format!("{:.2} MiB", v as f64 / 1048576.0)));
        }
        "languages" => (
            "Languages",
            info.get("audioLanguages").unwrap_or(&release["languages"]),
        ),
        "subtitles" => ("Subtitles", &info["subtitles"]),
        "links" => {
            return Some((
                "Links",
                metadata::links(m, None)
                    .into_iter()
                    .map(|l| format!("[{}]({})", l.label, l.url))
                    .collect::<Vec<_>>()
                    .join(" / "),
            ));
        }
        "release" => ("Release", &release["releaseTitle"]),
        "custom_formats" => ("Custom formats", &formats["customFormats"]),
        "custom_format_score" => ("Custom format score", &formats["customFormatScore"]),
        "indexer" => ("Indexer", &release["indexer"]),
        _ => return None,
    };
    Some((name, display(value)))
}

pub(super) fn build(c: &Config, m: &Message) -> Result<Vec<Outgoing>, &'static str> {
    let author = c
        .opt("author")
        .or_else(|| m.json["instanceName"].as_str())
        .unwrap_or("hrrdarr");
    let title = clip(&m.title, 256);
    let description = clip(metadata::summary(m), 4000);
    // Discord limits all textual parts of an embed together to 6000 characters.
    let mut remaining = 6000 - title.len() - description.len() - author.len();
    let mut embed = json!({"title":title,"description":description,"color":color(m.kind),"author":{"name":author},"timestamp":chrono::Utc::now().to_rfc3339()});
    if let Some(link) = metadata::links(m, None)
        .into_iter()
        .find(|l| matches!(l.label, "TVDb" | "TMDb"))
    {
        embed["url"] = json!(link.url);
    }
    let selection = match m.kind {
        EventKind::Grab => "grab_fields",
        EventKind::Import | EventKind::ImportComplete => "import_fields",
        EventKind::ManualInteraction => "manual_interaction_fields",
        _ => "",
    };
    let mut fields = Vec::new();
    for key in c.text(selection).split(',').map(str::trim) {
        if matches!(key, "poster" | "fanart") {
            if let Some(url) = metadata::image(m, key) {
                embed[if key == "poster" {
                    "thumbnail"
                } else {
                    "image"
                }] = json!({"url":url});
            }
        } else if let Some((name, value)) = field(m, key) {
            let value = clip(value.trim(), remaining.saturating_sub(name.len()).min(1024));
            if !value.is_empty() {
                remaining -= name.len() + value.len();
                fields.push(
                    json!({"name":name,"value":value,"inline":!matches!(key,"overview"|"release")}),
                );
            }
        }
    }
    if !fields.is_empty() {
        embed["fields"] = Value::Array(fields);
    }
    let mut body = json!({"username":c.opt("username").unwrap_or("hrrdarr"),"embeds":[embed]});
    if let Some(avatar) = c.opt("avatar_url") {
        body["avatar_url"] = json!(avatar);
    }
    Ok(vec![Outgoing::post_json(c.text("webhook_url"), body)])
}
