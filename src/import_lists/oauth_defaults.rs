//! Optional process-level OAuth application credential defaults and setup guidance
//! for import list providers (TMDb, Trakt, Simkl, MyAnimeList).
//!
//! Environment defaults supply application-level tokens/client credentials at runtime
//! without storing them in the database or exposing their values in API responses.
//! Explicit per-list secrets always take precedence. Per-user account access tokens
//! (such as `tmdb_tv_account` / `tmdb_movie_user` `access_token`) are never populated
//! from application environment defaults.
use super::model::OAuthSetupGuide;
use std::collections::BTreeMap;

const MAX_ENV_SECRET_BYTES: usize = 1024;

pub const ENV_TMDB_ACCESS_TOKEN: &str = "HRRDARR_TMDB_ACCESS_TOKEN";
pub const ENV_TRAKT_CLIENT_ID: &str = "HRRDARR_TRAKT_CLIENT_ID";
pub const ENV_TRAKT_CLIENT_SECRET: &str = "HRRDARR_TRAKT_CLIENT_SECRET";
pub const ENV_SIMKL_CLIENT_ID: &str = "HRRDARR_SIMKL_CLIENT_ID";
pub const ENV_MAL_CLIENT_ID: &str = "HRRDARR_MAL_CLIENT_ID";
pub const ENV_MAL_CLIENT_SECRET: &str = "HRRDARR_MAL_CLIENT_SECRET";

fn read_env_secret(var: &str) -> Option<String> {
    let raw = std::env::var(var).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_ENV_SECRET_BYTES
        || trimmed.chars().any(char::is_control)
    {
        return None;
    }
    Some(trimmed.to_owned())
}

/// Optional instance-wide TMDb v4 API read access token for TMDb list reads and v4
/// user-approval app requests. Never used as a per-user TMDb account grant token.
pub fn tmdb_access_token() -> Option<String> {
    read_env_secret(ENV_TMDB_ACCESS_TOKEN)
}

/// Environment variable providing a default application credential for `(implementation, secret)`.
pub fn env_var_for(implementation: &str, secret_name: &str) -> Option<&'static str> {
    match (implementation, secret_name) {
        (
            "tmdb" | "tmdb_tv_list" | "tmdb_tv_discover" | "tmdb_tv_person" | "tmdb_movie_person",
            "access_token",
        ) => Some(ENV_TMDB_ACCESS_TOKEN),
        ("trakt", "client_id") => Some(ENV_TRAKT_CLIENT_ID),
        ("trakt", "client_secret") => Some(ENV_TRAKT_CLIENT_SECRET),
        ("simkl", "client_id") => Some(ENV_SIMKL_CLIENT_ID),
        ("mal", "client_id") => Some(ENV_MAL_CLIENT_ID),
        ("mal", "client_secret") => Some(ENV_MAL_CLIENT_SECRET),
        _ => None,
    }
}

/// Whether a valid process-level environment default currently satisfies `(implementation, secret)`.
pub fn has_env_default(implementation: &str, secret_name: &str) -> bool {
    env_var_for(implementation, secret_name)
        .and_then(read_env_secret)
        .is_some()
}

/// Fills missing application credentials from process environment variables without overwriting
/// explicit per-list secrets or mixing an explicit `client_id` with another app's env secret.
pub fn apply_env_defaults(implementation: &str, secrets: &mut BTreeMap<String, String>) {
    match implementation {
        "tmdb" | "tmdb_tv_list" | "tmdb_tv_discover" | "tmdb_tv_person" | "tmdb_movie_person" => {
            if secrets.get("access_token").is_none_or(String::is_empty)
                && let Some(value) = tmdb_access_token()
            {
                secrets.insert("access_token".to_owned(), value);
            }
        }
        "simkl" => {
            if secrets.get("client_id").is_none_or(String::is_empty)
                && let Some(value) = env_var_for("simkl", "client_id").and_then(read_env_secret)
            {
                secrets.insert("client_id".to_owned(), value);
            }
        }
        "trakt" | "mal" => {
            let env_id = env_var_for(implementation, "client_id").and_then(read_env_secret);
            let env_secret = env_var_for(implementation, "client_secret").and_then(read_env_secret);
            let explicit_id = secrets.get("client_id").filter(|v| !v.is_empty()).cloned();
            let effective_id = match explicit_id {
                Some(id) => Some(id),
                None => {
                    if let Some(ref id) = env_id {
                        secrets.insert("client_id".to_owned(), id.clone());
                    }
                    env_id.clone()
                }
            };
            if secrets.get("client_secret").is_none_or(String::is_empty)
                && effective_id.is_some()
                && effective_id == env_id
                && let Some(secret) = env_secret
            {
                secrets.insert("client_secret".to_owned(), secret);
            }
        }
        _ => {}
    }
}

/// Setup guide advertised in `/api/v1/importlist/schema` for developer-app OAuth providers.
pub fn setup_guide(implementation: &str) -> Option<OAuthSetupGuide> {
    match implementation {
        "tmdb" | "tmdb_tv_list" | "tmdb_tv_discover" | "tmdb_tv_person" | "tmdb_movie_person"
        | "tmdb_tv_account" | "tmdb_movie_user" => Some(OAuthSetupGuide {
            provider: "tmdb",
            registration_url: "https://www.themoviedb.org/settings/api",
            env_vars: vec![ENV_TMDB_ACCESS_TOKEN],
            env_configured: tmdb_access_token().is_some(),
            instructions: "Create a TMDb API Read Access Token (v4) in your TMDb API settings. Paste it into the list or set HRRDARR_TMDB_ACCESS_TOKEN as the instance default for read-token lists and account approval requests.",
        }),
        "trakt" => Some(OAuthSetupGuide {
            provider: "trakt",
            registration_url: "https://trakt.tv/oauth/applications",
            env_vars: vec![ENV_TRAKT_CLIENT_ID, ENV_TRAKT_CLIENT_SECRET],
            env_configured: has_env_default("trakt", "client_id"),
            instructions: "Create a Trakt OAuth application with redirect URI urn:ietf:wg:oauth:2.0:oob. Paste the Client ID (and optional Client Secret) or set HRRDARR_TRAKT_CLIENT_ID / HRRDARR_TRAKT_CLIENT_SECRET, then authorize the saved list with a device code.",
        }),
        "simkl" => Some(OAuthSetupGuide {
            provider: "simkl",
            registration_url: "https://simkl.com/settings/developer/",
            env_vars: vec![ENV_SIMKL_CLIENT_ID],
            env_configured: has_env_default("simkl", "client_id"),
            instructions: "Create a Simkl developer application to obtain a Client ID. Paste it into the list or set HRRDARR_SIMKL_CLIENT_ID as the instance default, then sign in with a Simkl PIN.",
        }),
        "mal" => Some(OAuthSetupGuide {
            provider: "mal",
            registration_url: "https://myanimelist.net/apiconfig",
            env_vars: vec![ENV_MAL_CLIENT_ID, ENV_MAL_CLIENT_SECRET],
            env_configured: has_env_default("mal", "client_id"),
            instructions: "Register a MyAnimeList API client with your hrrdarr base URL ending in / as the App Redirect URL. Paste the Client ID (and Client Secret for web apps) or set HRRDARR_MAL_CLIENT_ID / HRRDARR_MAL_CLIENT_SECRET, then sign in.",
        }),
        _ => None,
    }
}
