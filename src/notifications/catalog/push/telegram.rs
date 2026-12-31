use super::*;

pub(super) fn fields() -> Vec<Field> {
    metadata::fields(
        vec![
            Field::secret("bot_token", "Bot token").required(),
            Field::text("chat_id", "Chat ID").required(),
            Field::number("topic_id", "Topic (thread) ID", 1, 2_147_483_647),
            Field::boolean("send_silently", "Send silently", false),
            Field::boolean("include_app_name", "Add application name to title", false),
            Field::boolean("include_instance_name", "Add instance name to title", false),
            Field::select("preview_link", "Preview link", "none", metadata::CHOICES)
                .help("Choose an enabled link."),
        ],
        false,
    )
}

pub(super) fn build(c: &Config, m: &Message) -> Result<Vec<Outgoing>, &'static str> {
    let mut title = String::new();
    if c.bool("include_app_name") {
        title.push_str("hrrdarr ");
    }
    if c.bool("include_instance_name")
        && let Some(name) = m.json["instanceName"].as_str()
    {
        title.push_str(&format!("[{name}] "));
    }
    title.push_str(&m.title);
    // After HTML parsing, title + summary + five link labels fit the 4096 character limit.
    let mut text = format!(
        "<b>{}</b>\n{}",
        html_escape::encode_text(&clip(&title, 256)),
        html_escape::encode_text(&clip(metadata::summary(m), 3500))
    );
    let mut preview = json!({"is_disabled":true});
    for link in metadata::links(m, Some(c)) {
        text.push_str(&format!("\n<a href=\"{}\">{}</a>", link.url, link.label));
        if link.label.eq_ignore_ascii_case(c.text("preview_link")) {
            preview = json!({"url":link.url});
        }
    }
    let mut body = json!({"link_preview_options":preview,"chat_id":c.text("chat_id"),"text":text,"parse_mode":"HTML","disable_notification":c.bool("send_silently")});
    if let Some(topic) = c.int("topic_id") {
        body["message_thread_id"] = json!(topic);
    }
    Ok(vec![Outgoing::post_json(
        format!(
            "https://api.telegram.org/bot{}/sendMessage",
            c.text("bot_token")
        ),
        body,
    )])
}
