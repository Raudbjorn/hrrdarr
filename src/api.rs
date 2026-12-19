//! Shared wire DTOs; serialized by the actual HTTP handlers and exported to TypeScript.
use serde::{Deserialize, Serialize};
use ts_rs::TS;
use uuid::Uuid;

#[derive(Debug, Serialize, TS)]
pub struct ApiErrorDetail {
    pub code: &'static str,
    pub message: &'static str,
}
#[derive(Debug, Serialize, TS)]
pub struct ApiErrorEnvelope {
    pub error: ApiErrorDetail,
}
impl ApiErrorEnvelope {
    pub fn new(code: &'static str, message: &'static str) -> Self {
        Self {
            error: ApiErrorDetail { code, message },
        }
    }
}
#[derive(Debug, Serialize, TS)]
pub struct LegacyError {
    pub error: String,
}
#[derive(Debug, Serialize, TS)]
pub struct ApiPage<T> {
    pub items: Vec<T>,
    pub total: i64,
    pub limit: u16,
    pub offset: u32,
}
#[derive(Debug, Deserialize, Serialize, TS)]
#[serde(deny_unknown_fields)]
pub struct ImportRequest {
    pub episode_id: i64,
    pub source: String,
    pub mode: String,
    pub destination: String,
}
#[derive(Debug, Serialize, TS)]
pub struct Operation {
    pub id: Uuid,
    pub target: crate::db::MediaTarget,
    pub status: String,
    pub message: String,
    pub error_code: Option<String>,
    pub path_failure_code: Option<String>,
    pub recovery_required: bool,
}
#[derive(Deserialize, TS)]
pub struct SnapshotOptions {
    pub application: crate::snapshots::Application,
    #[serde(default = "default_dry_run")]
    #[ts(as = "Option<bool>", optional)]
    pub dry_run: bool,
    #[serde(default)]
    #[ts(as = "Option<bool>", optional)]
    pub import_providers: bool,
    // Requires import_providers. Commits the rest of the import while unresolved source providers
    // stay unmapped and are reported as non-blocking provider_conflicts.
    #[serde(default)]
    #[ts(as = "Option<bool>", optional)]
    pub allow_unmapped_providers: bool,
}
fn default_dry_run() -> bool {
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
pub enum MediaDomain {
    Tv,
    Movies,
}
impl MediaDomain {
    pub fn parse(value: &str) -> Result<Self, &'static str> {
        match value {
            "tv" => Ok(Self::Tv),
            "movies" => Ok(Self::Movies),
            _ => Err("Media domain must be tv or movies"),
        }
    }
}

/// Shared per-domain download-client capacity limit enforced by provider and tag operations.
pub(crate) const MAX_DOMAIN_CLIENTS: usize = 128;

/// Tri-state patch field distinguishing omitted JSON keys from explicit `null` and present values.
#[derive(Clone, Debug, Default)]
pub enum Change<T> {
    #[default]
    Missing,
    Null,
    Value(T),
}
impl<T: Serialize> Serialize for Change<T> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        match self {
            Self::Value(v) => v.serialize(s),
            Self::Missing | Self::Null => s.serialize_none(),
        }
    }
}
impl<T> Change<T> {
    pub(crate) fn is_missing(&self) -> bool {
        matches!(self, Self::Missing)
    }
}
// Patch fields distinguish omission from explicit null without exposing an untyped DTO.
pub(crate) fn change<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> std::result::Result<Change<T>, D::Error> {
    Ok(Option::<T>::deserialize(d)?
        .map(Change::Value)
        .unwrap_or(Change::Null))
}

/// Lowercase hex SHA-256 digest used for stable release and receipt keys.
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, bytes)
        .as_ref()
        .iter()
        .map(|v| format!("{v:02x}"))
        .collect()
}
