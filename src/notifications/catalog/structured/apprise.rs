use super::super::push::metadata;
use super::*;

pub(super) fn fields() -> Vec<Field> {
    vec![
        Field::url("server_url", "Apprise API URL").required(),
        Field::text("configuration_key", "Configuration key")
            .help("Persistent key; leave empty to use stateless URLs."),
        Field::secret("stateless_urls", "Stateless URLs")
            .help("Comma or space separated Apprise URLs."),
        Field::text("tags", "Tags"),
        Field::boolean("include_poster", "Attach poster", false),
        Field::select(
            "notification_type",
            "Notification type",
            "info",
            &["info", "success", "warning", "failure"],
        ),
        Field::text("username", "Username"),
        Field::secret("password", "Password"),
    ]
}

pub(super) fn build(c: &Config, m: &Message) -> Result<Vec<Outgoing>, &'static str> {
    let base = c.text("server_url").trim_end_matches('/').to_owned();
    let mut body = json!({
        "title": clip(&m.title, 250),
        "body": clip(&m.text, 3500),
        "type": c.opt("notification_type").unwrap_or("info"),
    });

    if let Some(tags) = c.opt("tags") {
        body["tag"] = json!(tags);
    }
    if c.bool("include_poster")
        && let Some(url) = metadata::image(m, "poster")
    {
        body["attachment"] = json!(url);
    }
    let url = if let Some(key) = c.opt("configuration_key") {
        let mut url = url::Url::parse(&format!("{base}/notify")).map_err(|_| "invalid_url")?;
        url.path_segments_mut()
            .map_err(|_| "invalid_url")?
            .push(key);
        String::from(url)
    } else {
        body["urls"] = json!(c.text("stateless_urls"));
        format!("{base}/notify")
    };
    let mut request = Outgoing::post_json(url, body);
    if let Some(user) = c.opt("username") {
        request = request.header("Authorization", basic_auth(user, c.text("password")));
    }
    Ok(vec![request])
}
