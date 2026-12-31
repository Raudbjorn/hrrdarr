use super::*;

pub(super) fn fields() -> Vec<Field> {
    metadata::fields(
        vec![
            Field::url("server_url", "Server URL").required(),
            Field::secret("app_token", "Application token").required(),
            Field::number("priority", "Priority", 0, 10).default_int(5),
            Field::boolean("include_poster", "Include poster", false),
            Field::select("preferred_link", "Open on tap", "none", metadata::CHOICES)
                .help("Choose an enabled link."),
        ],
        true,
    )
}

pub(super) fn build(c: &Config, m: &Message) -> Result<Vec<Outgoing>, &'static str> {
    let mut text = clip(metadata::summary(m), 3500);
    let mut extras = json!({"client::display":{"contentType":"text/plain"}});
    let links = metadata::links(m, Some(c));
    let poster = metadata::image(m, "poster").filter(|_| c.bool("include_poster"));
    if poster.is_some() || !links.is_empty() {
        extras["client::display"]["contentType"] = json!("text/markdown");
        // Keep release titles from injecting Markdown images or links.
        text = text
            .replace('\\', "\\\\")
            .replace('[', "\\[")
            .replace('<', "&lt;");
    }
    if let Some(url) = poster {
        text.push_str(&format!("\n\n![](<{url}>)"));
        extras["client::notification"]["bigImageUrl"] = json!(url);
    }
    for link in links {
        text.push_str(&format!("\n\n[{}]({})", link.label, link.url));
        if link.label.eq_ignore_ascii_case(c.text("preferred_link")) {
            extras["client::notification"]["click"]["url"] = json!(link.url);
        }
    }
    let url = format!("{}/message", c.text("server_url").trim_end_matches('/'));
    let body = json!({"title":clip(&m.title,250),"message":text,"priority":c.int("priority").unwrap_or(5),"extras":extras});
    Ok(vec![
        Outgoing::post_json(url, body).header("X-Gotify-Key", c.text("app_token")),
    ])
}
