//! Provider error types and HTTP status/envelope mapping.
use crate::api::ApiErrorEnvelope;
use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use uuid::Uuid;

#[derive(Debug)]
pub(crate) enum Error {
    Plain(StatusCode, &'static str, &'static str),
    RateLimited(u32),
}
impl IntoResponse for Error {
    fn into_response(self) -> Response {
        match self {
            Self::Plain(status, code, message) => {
                (status, Json(ApiErrorEnvelope::new(code, message))).into_response()
            }
            Self::RateLimited(seconds) => (
                StatusCode::TOO_MANY_REQUESTS,
                [(axum::http::header::RETRY_AFTER, seconds.to_string())],
                Json(ApiErrorEnvelope::new(
                    "rate_limited",
                    "Provider is temporarily unavailable; retry after the indicated interval",
                )),
            )
                .into_response(),
        }
    }
}
impl From<libsql::Error> for Error {
    fn from(error: libsql::Error) -> Self {
        if matches!(
            &error,
            libsql::Error::SqliteFailure(_, message)
                | libsql::Error::RemoteSqliteFailure(_, _, message)
                if message.contains("download_client_capacity")
        ) {
            return capacity();
        }
        eprintln!(
            "{}",
            serde_json::json!({"level":"ERROR","event":"provider_database_error","correlation_id":Uuid::new_v4(),"error_class":format!("{:?}",std::mem::discriminant(&error))})
        );
        Self::Plain(
            StatusCode::INTERNAL_SERVER_ERROR,
            "provider_database_error",
            "Provider operation failed; no partial configuration committed",
        )
    }
}
pub(crate) type Result<T> = std::result::Result<T, Error>;

pub(super) fn capacity() -> Error {
    Error::Plain(
        StatusCode::TOO_MANY_REQUESTS,
        "download_client_capacity",
        "Media domain already holds the maximum number of download clients",
    )
}

pub(super) fn bad() -> Error {
    invalid("Invalid provider configuration")
}
/// `bad`, naming the field and its rule as the provider form labels it. Never quotes the value.
pub(super) fn invalid(message: &'static str) -> Error {
    Error::Plain(StatusCode::BAD_REQUEST, "invalid_provider_config", message)
}
pub(super) fn no_scope() -> Error {
    invalid("Scopes: enable TV, movies or both")
}
pub(super) fn bad_tags() -> Error {
    invalid("Eligibility tags: choose at most 200 different existing tags")
}
pub(super) fn bad_endpoint() -> Error {
    invalid(
        "Endpoint: enter an http:// or https:// address without a user name, password, query or fragment",
    )
}
pub(super) fn bad_category(tv: bool) -> Error {
    invalid(if tv {
        "TV download category: use 1 to 64 characters without , * / \\ { } or outer spaces"
    } else {
        "Movie download category: use 1 to 64 characters without , * / \\ { } or outer spaces"
    })
}
pub(super) fn bad_label(tv: bool) -> Error {
    invalid(if tv {
        "TV download category: use 1 to 64 lowercase letters, digits, dots, dashes or underscores"
    } else {
        "Movie download category: use 1 to 64 lowercase letters, digits, dots, dashes or underscores"
    })
}
pub(super) fn same_category() -> Error {
    invalid("Download category: TV and movies need different ones")
}
pub(super) fn credentials_required() -> Error {
    Error::Plain(
        StatusCode::BAD_REQUEST,
        "provider_credentials_required",
        "Credentials: this client cannot be used without them",
    )
}
pub(super) fn conflict() -> Error {
    Error::Plain(
        StatusCode::CONFLICT,
        "provider_revision_conflict",
        "Provider revision or immutable implementation conflicts",
    )
}
pub(super) fn missing() -> Error {
    Error::Plain(
        StatusCode::NOT_FOUND,
        "provider_not_found",
        "Provider does not exist",
    )
}
pub(super) fn locked() -> Error {
    Error::Plain(
        StatusCode::SERVICE_UNAVAILABLE,
        "provider_credentials_locked",
        "Provider credentials cannot be unlocked; check the independently stored key",
    )
}
pub(super) fn corrupt() -> Error {
    Error::Plain(
        StatusCode::INTERNAL_SERVER_ERROR,
        "invalid_stored_provider",
        "Stored provider configuration is invalid",
    )
}
