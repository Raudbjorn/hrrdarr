//! Error bodies the pinned clients can show: validation problems as the upstream array of
//! `propertyName`/`errorMessage`, everything else as one `message`.
use super::*;
use axum::extract::rejection::{JsonRejection, QueryRejection};
use futures_util::FutureExt;

const MAX_REASON: usize = 512;
/// The native code for a writer lock that stayed taken. The same request can succeed later.
const BUSY: &str = "database_busy";

#[derive(Debug)]
pub(super) struct Failure {
    status: StatusCode,
    reason: Option<Reason>,
}
#[derive(Debug)]
struct Reason {
    code: String,
    message: String,
    property: Option<String>,
}
impl Failure {
    pub(super) fn status(&self) -> StatusCode {
        self.status
    }
    pub(super) fn new(status: StatusCode) -> Self {
        Self {
            status,
            reason: None,
        }
    }
    /// A refusal described by this module's own fixed text.
    pub(super) fn because(
        status: StatusCode,
        code: &str,
        message: impl Into<String>,
        property: Option<&str>,
    ) -> Self {
        Self {
            status,
            reason: Some(Reason {
                code: code.into(),
                message: message.into(),
                property: property.map(str::to_owned),
            }),
        }
    }
    /// A conflict and why it happened. Clients show the message, so say what to do about it.
    pub(super) fn conflict(message: &str) -> Self {
        Self::because(StatusCode::CONFLICT, "conflict", message, None)
    }
    /// A lock conflict the client can retry; the response says when.
    fn busy() -> Self {
        Self::because(
            StatusCode::SERVICE_UNAVAILABLE,
            BUSY,
            "Database is busy. Try again shortly.",
            None,
        )
    }
    /// Keep the code and message of a native API error. Server-side failures stay generic, except
    /// a busy database.
    pub(super) fn native(error: impl IntoResponse) -> Self {
        let response = error.into_response();
        let status = response.status();
        if status.is_server_error() && status != StatusCode::SERVICE_UNAVAILABLE {
            return Self::new(status);
        }
        // Native errors are complete in memory, so this never waits.
        let body = axum::body::to_bytes(response.into_body(), 16 * 1024)
            .now_or_never()
            .and_then(std::result::Result::ok)
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
        let detail = |key: &str| {
            body.as_ref()
                .and_then(|b| b["error"][key].as_str())
                .map(str::to_owned)
        };
        if status.is_server_error() {
            return if detail("code").as_deref() == Some(BUSY) {
                Self::busy()
            } else {
                Self::new(status)
            };
        }
        Self {
            status,
            reason: detail("code").map(|code| Reason {
                message: detail("message").unwrap_or_else(|| code.clone()),
                code,
                property: None,
            }),
        }
    }
    pub(super) fn is(&self, status: StatusCode) -> bool {
        self.status == status
    }
    /// Name the wire field a native validation error is about.
    pub(super) fn on(mut self, property: &str) -> Self {
        if let Some(reason) = &mut self.reason {
            reason.property.get_or_insert_with(|| property.into());
        }
        self
    }
    /// Say which part of a larger body the reason is about.
    pub(super) fn within(mut self, part: &str) -> Self {
        if let Some(reason) = &mut self.reason {
            reason.message = format!("{part}: {}", reason.message);
        }
        self
    }
    /// A selector or body field this route does not support.
    pub(super) fn unknown<'a>(kind: &str, mut names: impl Iterator<Item = &'a String>) -> Self {
        let name = names.next().map_or("", String::as_str);
        let name: String = name.chars().filter(|c| !c.is_control()).take(64).collect();
        Self::because(
            StatusCode::BAD_REQUEST,
            "unsupported_field",
            format!("Unsupported {kind} '{name}'"),
            Some(&name),
        )
    }
    pub(super) fn json(error: JsonRejection) -> Self {
        if error.status() == StatusCode::PAYLOAD_TOO_LARGE {
            return Self::new(error.status());
        }
        Self::parse(&error.body_text())
    }
    pub(super) fn query(error: QueryRejection) -> Self {
        Self::parse(&error.body_text())
    }
    pub(super) fn value(error: serde_json::Error) -> Self {
        Self::parse(&error.to_string())
    }
    /// Describe a decoding error by field and expected type, without repeating the sent value.
    fn parse(text: &str) -> Self {
        let text = redacted(text);
        let text = text
            .split_once("target type: ")
            .map_or(text.as_str(), |(_, t)| t);
        let named = ["unknown field `", "missing field `"]
            .iter()
            .find_map(|m| text.split_once(m))
            .and_then(|(_, rest)| rest.split_once('`'))
            .map(|(name, _)| name);
        let path = text
            .split_once(": ")
            .map(|(path, _)| path)
            .filter(|path| !path.contains(' '));
        let property = named
            .or(path)
            .map(|p| p.chars().take(64).collect::<String>());
        let message: String = text.chars().take(MAX_REASON).collect();
        Self::because(
            StatusCode::BAD_REQUEST,
            "invalid_body",
            message,
            property.as_deref(),
        )
    }
}
/// Remove sent values from a decoding error before anything else reads it: strings are quoted with
/// escapes, and an unknown enum value is in backticks.
fn redacted(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let (mut quoted, mut escaped) = (false, false);
    for c in text.chars() {
        if quoted {
            let closes = c == '"' && !escaped;
            escaped = c == '\\' && !escaped;
            quoted = !closes;
        } else if c == '"' {
            quoted = true;
            // `string "…"` reads as `string`.
            out.truncate(out.trim_end().len());
        } else if !c.is_control() {
            out.push(c);
        }
    }
    const VARIANT: &str = "unknown variant";
    if let (Some(start), Some(end)) = (out.find(VARIANT), out.rfind("`, expected"))
        && start < end
    {
        out.replace_range(start + VARIANT.len()..=end, "");
    }
    out
}
impl From<libsql::Error> for Failure {
    fn from(error: libsql::Error) -> Self {
        if crate::db::is_busy(&error) {
            return Self::busy();
        }
        Self::new(StatusCode::SERVICE_UNAVAILABLE)
    }
}
impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        let Some(reason) = self.reason else {
            let message = match self.status {
                StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY => "Invalid request",
                StatusCode::NOT_FOUND => "Resource not found",
                StatusCode::CONFLICT => {
                    "The request conflicts with the current state; reload and try again"
                }
                StatusCode::PRECONDITION_FAILED | StatusCode::PRECONDITION_REQUIRED => {
                    "The resource changed since it was read; reload and try again"
                }
                StatusCode::PAYLOAD_TOO_LARGE => {
                    "The request or its result exceeds the size limit; narrow the selection"
                }
                StatusCode::TOO_MANY_REQUESTS => "Too many requests; try again later",
                StatusCode::BAD_GATEWAY => "The remote service did not answer correctly",
                s if s.is_client_error() => "The request was refused",
                _ => "Unable to read this resource",
            };
            return (self.status, Json(json!({"message":message}))).into_response();
        };
        // The pinned clients only read validation failures from a 400 array.
        if matches!(
            self.status,
            StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY
        ) {
            let failure = json!([{"propertyName":reason.property.unwrap_or_default(),
                "errorMessage":reason.message,"severity":"error","errorCode":reason.code}]);
            return (StatusCode::BAD_REQUEST, Json(failure)).into_response();
        }
        let retry = reason.code == BUSY;
        let mut response = (
            self.status,
            Json(json!({"message":reason.message,"errorCode":reason.code})),
        )
            .into_response();
        if retry {
            response.headers_mut().insert(
                axum::http::header::RETRY_AFTER,
                axum::http::HeaderValue::from_static("1"),
            );
        }
        response
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Debug, serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Sample {
        #[allow(dead_code)]
        count: u32,
    }
    fn reason(raw: &str) -> Reason {
        Failure::value(serde_json::from_str::<Sample>(raw).unwrap_err())
            .reason
            .unwrap()
    }

    #[test]
    fn decoding_errors_name_the_field_but_not_the_sent_value() {
        let unknown = reason(r#"{"extra":1}"#);
        assert_eq!(unknown.property.as_deref(), Some("extra"));
        assert_eq!(reason("{}").property.as_deref(), Some("count"));
        let secret = reason(r#"{"count":"secret-sentinel"}"#);
        assert!(!secret.message.contains("secret-sentinel"), "{secret:?}");
        assert!(secret.message.contains("expected u32"), "{secret:?}");
        // Quotes, escapes and look-alike text inside the value do not end it early.
        for sent in [
            r#"a\"secret-sentinel"#,
            r#"a\\\"secret-sentinel"#,
            r#"\"missing field `secret-sentinel`"#,
            r#"target type: secret-sentinel: \""#,
        ] {
            let secret = reason(&format!(r#"{{"count":"{sent}"}}"#));
            assert!(!format!("{secret:?}").contains("sentinel"), "{secret:?}");
            assert!(secret.message.contains("expected u32"), "{secret:?}");
        }
        #[derive(Debug, serde::Deserialize)]
        enum Choice {
            #[allow(dead_code)]
            Known,
        }
        let error = serde_json::from_str::<Choice>(r#""secret-sentinel""#).unwrap_err();
        let choice = Failure::value(error).reason.unwrap();
        assert!(!choice.message.contains("sentinel"), "{choice:?}");
        assert!(choice.message.contains("expected `Known`"), "{choice:?}");
    }
    #[test]
    fn native_reasons_survive_but_storage_details_do_not() {
        let error = |status| {
            (
                status,
                Json(crate::api::ApiErrorEnvelope::new("in_use", "Still in use")),
            )
        };
        let kept = Failure::native(error(StatusCode::CONFLICT));
        assert_eq!(kept.reason.unwrap().message, "Still in use");
        assert!(
            Failure::native(error(StatusCode::SERVICE_UNAVAILABLE))
                .reason
                .is_none()
        );
    }
    #[test]
    fn a_busy_database_stays_retryable() {
        let busy = crate::api::ApiErrorEnvelope::new(BUSY, "Database is busy. Try again shortly.");
        let native = (StatusCode::SERVICE_UNAVAILABLE, Json(busy));
        let response = Failure::native(native).into_response();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(response.headers()["retry-after"], "1");
        let other = Failure::new(StatusCode::SERVICE_UNAVAILABLE).into_response();
        assert!(!other.headers().contains_key("retry-after"));
    }
}
