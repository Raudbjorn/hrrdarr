use super::*;

pub(super) fn fields() -> Vec<Field> {
    metadata::fields(
        vec![
            Field::secret("api_key", "API key").required(),
            Field::text("notification_name", "Notification name").required(),
            Field::boolean("include_poster", "Include poster", false),
            Field::boolean("time_sensitive", "Time sensitive", false),
        ],
        false,
    )
}

pub(super) fn build(c: &Config, m: &Message) -> Result<Vec<Outgoing>, &'static str> {
    let mut url =
        url::Url::parse("https://api.pushcut.io/v1/notifications").map_err(|_| "invalid_url")?;
    url.path_segments_mut()
        .map_err(|_| "invalid_url")?
        .push(c.text("notification_name"));
    let mut body = json!({"title":clip(&m.title,250),"text":clip(metadata::summary(m),1000),"isTimeSensitive":c.bool("time_sensitive")});
    if c.bool("include_poster")
        && let Some(url) = metadata::image(m, "poster")
    {
        body["image"] = json!(url);
    }
    let links = metadata::links(m, Some(c));
    if !links.is_empty() {
        body["actions"] = Value::Array(
            links
                .into_iter()
                .map(|link| json!({"name":link.label,"url":link.url}))
                .collect(),
        );
    }
    Ok(vec![
        Outgoing::post_json(String::from(url), body).header("API-Key", c.text("api_key")),
    ])
}
