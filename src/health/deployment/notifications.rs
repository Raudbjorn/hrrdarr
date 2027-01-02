//! Optional operator-chosen notices. Never send identifiers, keys, or library data.
use super::*;
use serde::Deserialize;

const MAX_BYTES: usize = 8192;
const FAILED: &str = "check_failed";

pub(super) fn source(raw: &str) -> Result<Url, &'static str> {
    let url = endpoint(raw)?;
    if url.scheme() != "https"
        && !matches!(url.host(), Some(url::Host::Ipv4(ip)) if ip.is_loopback())
        && !matches!(url.host(),Some(url::Host::Ipv6(ip)) if ip.is_loopback())
    {
        return Err(INVALID);
    }
    Ok(url)
}

#[derive(Deserialize)]
struct Notification {
    #[serde(rename = "type", alias = "Type")]
    level: serde_json::Value,
    #[serde(default, alias = "Message")]
    message: Option<String>,
    #[serde(default, rename = "wikiUrl", alias = "WikiUrl")]
    wiki: Option<String>,
}

fn decode(raw: &[u8], id: &HealthIdentity) -> Outcome {
    if raw.len() > MAX_BYTES {
        return Err(FAILED);
    }
    let Some(value) = serde_json::from_slice::<Option<Notification>>(raw).map_err(|_| FAILED)?
    else {
        return Ok(None);
    };
    let severity = match value.level {
        serde_json::Value::String(text) => match text.to_ascii_lowercase().as_str() {
            "ok" => HealthSeverity::Ok,
            "notice" => Notice,
            "warning" => Warning,
            "error" => Error,
            _ => return Err(FAILED),
        },
        number => HealthSeverity::parse(number.as_i64().ok_or(FAILED)?).map_err(|_| FAILED)?,
    };
    if severity == HealthSeverity::Ok {
        return Ok(None);
    }
    let text = value
        .message
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 2048 && !s.chars().any(char::is_control))
        .ok_or(FAILED)?;
    let mut notice = issue(
        id,
        "ServerSideNotificationService",
        severity,
        "server_notification",
        text,
    );
    if let Some(raw) = value.wiki
        && raw.len() <= 2048
        && let Ok(url) = Url::parse(&raw)
        && url.as_str().len() <= 2048
        && url.scheme() == "https"
        && url.domain() == Some("wiki.servarr.com")
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && url.query().is_none()
    {
        notice.wiki_url = url.into();
    }
    Ok(Some(notice))
}

pub(super) async fn fetch(url: Option<&Url>, id: &HealthIdentity) -> Outcome {
    let Some(url) = url else {
        return Ok(None);
    };
    let mut response = crate::proxy::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(4))
        .build()
        .map_err(|_| FAILED)?
        .get(url.clone())
        .send()
        .await
        .map_err(|_| FAILED)?;
    if response.status() == reqwest::StatusCode::NO_CONTENT {
        return Ok(None);
    }
    if !response.status().is_success()
        || response
            .content_length()
            .is_some_and(|n| n > MAX_BYTES as u64)
    {
        return Err(FAILED);
    }
    let mut data = Vec::new();
    while let Some(bytes) = response.chunk().await.map_err(|_| FAILED)? {
        if bytes.len() > MAX_BYTES - data.len() {
            return Err(FAILED);
        }
        data.extend_from_slice(&bytes);
    }
    decode(&data, id)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn optional_notices_are_bounded_and_trust_only_wiki_links() {
        let id = HealthIdentity {
            scope: HealthScope::System,
            check_key: "server_notification".into(),
        };
        assert!(source("http://example.invalid").is_err());
        assert!(source("https://example.invalid?key=x").is_err());
        assert!(fetch(None, &id).await.unwrap().is_none());
        assert!(decode(br#"{"Type":0}"#, &id).unwrap().is_none());
        assert!(decode(br#"{"Type":8}"#, &id).is_err());
        assert!(decode(&vec![b' '; MAX_BYTES + 1], &id).is_err());
        // Percent-encoding can exceed the storage column even for a short source URL.
        let expanded = serde_json::json!({"type":1,"message":"Notice","wikiUrl":format!("https://wiki.servarr.com/{}","Þ".repeat(600))});
        let expanded = decode(expanded.to_string().as_bytes(), &id)
            .unwrap()
            .unwrap();
        assert!(expanded.wiki_url.len() <= 2048);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = source(&format!("http://{}/notice", listener.local_addr().unwrap())).unwrap();
        let app = axum::Router::new().fallback(|| async {
            r#"{"Type":"Warning","Message":"Scheduled maintenance","WikiUrl":"javascript:unsafe"}"#
        });
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let issue = fetch(Some(&url), &id).await.unwrap().unwrap();
        assert_eq!(issue.severity, Warning);
        assert_eq!(issue.message, "Scheduled maintenance");
        assert!(issue.wiki_url.starts_with("https://wiki.servarr.com/"));
        task.abort();
    }
}
