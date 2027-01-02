//! OpenID Connect Back-Channel Logout 1.0 (`POST /logout/backchannel`).
use super::*;
use axum::body::Bytes;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use openidconnect::{
    JsonWebKey, JsonWebKeyAlgorithm,
    core::{CoreJsonWebKey, CoreJsonWebKeyUse, CoreJwsSigningAlgorithm},
};
use serde::Deserialize;
use serde_json::Value;

const BACKCHANNEL_EVENT: &str = "http://schemas.openid.net/event/backchannel-logout";
const MAX_TOKEN_BYTES: usize = 8192;
const CLOCK_SKEW_SECS: i64 = 300;
const EXP_LEEWAY_SECS: i64 = 60;
const MAX_EXP_HORIZON_SECS: i64 = 24 * 3600;
const MIN_REPLAY_RETENTION_SECS: i64 = 600;

fn with_no_store(mut response: Response) -> Response {
    response.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    response
}

fn bad_logout() -> Response {
    with_no_store(host_error(
        StatusCode::BAD_REQUEST,
        "invalid_logout_token",
        "Invalid logout token",
    ))
}

#[derive(Deserialize)]
struct Header {
    alg: String,
    #[serde(default)]
    typ: Option<String>,
    #[serde(default)]
    kid: Option<String>,
}

struct ParsedLogoutToken {
    alg: CoreJwsSigningAlgorithm,
    kid: Option<String>,
    signing_input: String,
    signature: Vec<u8>,
    sub: Option<String>,
    sid: Option<String>,
    jti: String,
    replay_until: i64,
}

fn parse_asymmetric_alg(alg: &str) -> Option<CoreJwsSigningAlgorithm> {
    match alg {
        "RS256" => Some(CoreJwsSigningAlgorithm::RsaSsaPkcs1V15Sha256),
        "RS384" => Some(CoreJwsSigningAlgorithm::RsaSsaPkcs1V15Sha384),
        "RS512" => Some(CoreJwsSigningAlgorithm::RsaSsaPkcs1V15Sha512),
        "PS256" => Some(CoreJwsSigningAlgorithm::RsaSsaPssSha256),
        "PS384" => Some(CoreJwsSigningAlgorithm::RsaSsaPssSha384),
        "PS512" => Some(CoreJwsSigningAlgorithm::RsaSsaPssSha512),
        "ES256" => Some(CoreJwsSigningAlgorithm::EcdsaP256Sha256),
        "ES384" => Some(CoreJwsSigningAlgorithm::EcdsaP384Sha384),
        "ES512" => Some(CoreJwsSigningAlgorithm::EcdsaP521Sha512),
        "EdDSA" => Some(CoreJwsSigningAlgorithm::EdDsa),
        _ => None,
    }
}

fn valid_typ(typ: Option<&str>) -> bool {
    match typ {
        None => true,
        Some(value) => matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "logout+jwt" | "application/logout+jwt" | "jwt" | "application/jwt"
        ),
    }
}

fn audience_matches(value: &Value, client_id: &str) -> bool {
    match value {
        Value::String(aud) => aud == client_id,
        Value::Array(list) => list
            .iter()
            .any(|item| item.as_str().is_some_and(|aud| aud == client_id)),
        _ => false,
    }
}

fn optional_nonempty_str(
    claims: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<Option<String>, ()> {
    match claims.get(key) {
        None => Ok(None),
        Some(Value::String(value))
            if !value.is_empty() && value.len() <= 512 && !value.chars().any(char::is_control) =>
        {
            Ok(Some(value.clone()))
        }
        _ => Err(()),
    }
}

fn parse_logout_token(
    raw: &str,
    expected_issuer: &str,
    expected_client_id: &str,
    now: i64,
) -> Result<ParsedLogoutToken, ()> {
    if raw.is_empty() || raw.len() > MAX_TOKEN_BYTES || raw.bytes().any(|b| b.is_ascii_control()) {
        return Err(());
    }
    let mut parts = raw.split('.');
    let (Some(header_b64), Some(payload_b64), Some(sig_b64), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(());
    };
    if header_b64.is_empty() || payload_b64.is_empty() || sig_b64.is_empty() {
        return Err(());
    }
    let header_bytes = B64.decode(header_b64).map_err(|_| ())?;
    let payload_bytes = B64.decode(payload_b64).map_err(|_| ())?;
    let signature = B64.decode(sig_b64).map_err(|_| ())?;
    if signature.is_empty() {
        return Err(());
    }
    let header: Header = serde_json::from_slice(&header_bytes).map_err(|_| ())?;
    if !valid_typ(header.typ.as_deref()) {
        return Err(());
    }
    let alg = parse_asymmetric_alg(&header.alg).ok_or(())?;
    let Value::Object(claims) = serde_json::from_slice::<Value>(&payload_bytes).map_err(|_| ())?
    else {
        return Err(());
    };
    // OIDC Back-Channel Logout 1.0 Section 2.4 & 2.6: nonce MUST NOT be present.
    if claims.contains_key("nonce") {
        return Err(());
    }
    if claims.get("iss").and_then(Value::as_str) != Some(expected_issuer) {
        return Err(());
    }
    if !claims
        .get("aud")
        .is_some_and(|aud| audience_matches(aud, expected_client_id))
    {
        return Err(());
    }
    let iat = claims.get("iat").and_then(Value::as_i64).ok_or(())?;
    if iat > now.saturating_add(CLOCK_SKEW_SECS) {
        return Err(());
    }
    // OIDC Back-Channel Logout 1.0 (Errata Set 1) requires short-lived integer `exp`.
    // Retain the replay marker through the entire acceptance window (`exp + EXP_LEEWAY_SECS`).
    let exp = claims.get("exp").and_then(Value::as_i64).ok_or(())?;
    if exp <= now.saturating_sub(EXP_LEEWAY_SECS) || exp > now.saturating_add(MAX_EXP_HORIZON_SECS)
    {
        return Err(());
    }
    let replay_until = exp
        .saturating_add(EXP_LEEWAY_SECS)
        .max(now.saturating_add(MIN_REPLAY_RETENTION_SECS));
    let jti = optional_nonempty_str(&claims, "jti")?.ok_or(())?;
    let events = claims.get("events").and_then(Value::as_object).ok_or(())?;
    if !events.get(BACKCHANNEL_EVENT).is_some_and(Value::is_object) {
        return Err(());
    }
    let sub = optional_nonempty_str(&claims, "sub")?;
    let sid = optional_nonempty_str(&claims, "sid")?;
    if sub.is_none() && sid.is_none() {
        return Err(());
    }
    Ok(ParsedLogoutToken {
        alg,
        kid: header.kid,
        signing_input: format!("{header_b64}.{payload_b64}"),
        signature,
        sub,
        sid,
        jti,
        replay_until,
    })
}

fn verify_signature(token: &ParsedLogoutToken, keys: &[CoreJsonWebKey]) -> bool {
    for key in keys {
        if matches!(key.key_use(), Some(CoreJsonWebKeyUse::Encryption)) {
            continue;
        }
        if let Some(kid) = &token.kid
            && key.key_id().map(|id| id.as_str()) != Some(kid.as_str())
        {
            continue;
        }
        match key.signing_alg() {
            JsonWebKeyAlgorithm::Algorithm(alg) if alg == &token.alg => {}
            JsonWebKeyAlgorithm::Unspecified => {}
            _ => continue,
        }
        if key
            .verify_signature(&token.alg, token.signing_input.as_bytes(), &token.signature)
            .is_ok()
        {
            return true;
        }
    }
    false
}

fn extract_form_token(headers: &HeaderMap, body: &[u8]) -> Result<String, ()> {
    let mut content_types = headers.get_all(axum::http::header::CONTENT_TYPE).iter();
    let media = content_types
        .next()
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .map(str::trim)
        .ok_or(())?;
    if content_types.next().is_some()
        || !media.eq_ignore_ascii_case("application/x-www-form-urlencoded")
    {
        return Err(());
    }
    let mut found = None;
    for (name, value) in url::form_urlencoded::parse(body) {
        if name == "logout_token" && found.replace(value.into_owned()).is_some() {
            return Err(());
        }
    }
    found.filter(|v| !v.is_empty()).ok_or(())
}

pub(in crate::host::auth) async fn logout(
    State(auth): State<Auth>,
    Extension(ctx): Extension<EffectiveRequestContext>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(provider) = auth
        .0
        .oidc
        .as_ref()
        .filter(|_| auth.0.method != AuthMethod::External)
    else {
        return with_no_store(forbidden());
    };
    let Ok(raw_token) = extract_form_token(&headers, &body) else {
        return bad_logout();
    };
    let permit = match provider.begin_backchannel(&ctx).await {
        Ok(permit) => permit,
        Err(response) => return with_no_store(response),
    };
    let now = unix_now();
    let Ok(parsed) = parse_logout_token(
        &raw_token,
        provider.issuer_str(),
        provider.client_id_str(),
        now,
    ) else {
        return bad_logout();
    };
    let metadata = match provider.discover().await {
        Ok(metadata) => metadata,
        Err(response) => return with_no_store(response),
    };
    if metadata.issuer().as_str() != provider.issuer_str() {
        return with_no_store(unavailable());
    }
    if !verify_signature(&parsed, metadata.jwks().keys()) {
        return bad_logout();
    }
    // Run persistent jti claim and session revocation inside one atomic DB transaction in a
    // detached task so client disconnects cannot cancel revocation or strand a jti marker.
    let auth_task = auth.clone();
    let result = tokio::spawn(async move {
        let _permit = permit;
        let Some(provider) = auth_task.0.oidc.as_ref() else {
            return with_no_store(forbidden());
        };
        let revoke = if parsed
            .sub
            .as_deref()
            .is_some_and(|sub| sub != provider.subject_str())
        {
            None
        } else {
            Some((parsed.sub.as_deref(), parsed.sid.as_deref()))
        };
        match auth_task
            .apply_oidc_backchannel_logout(
                &provider.identity(),
                &parsed.jti,
                parsed.replay_until,
                now,
                revoke,
            )
            .await
        {
            Ok(true) => with_no_store(StatusCode::OK.into_response()),
            Ok(false) => bad_logout(),
            Err(response) => with_no_store(response),
        }
    })
    .await;
    match result {
        Ok(response) => response,
        Err(_) => with_no_store(unavailable()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};
    use serde_json::json;

    fn sign(key: &Ed25519KeyPair, header: Value, claims: Value) -> String {
        let h = B64.encode(header.to_string());
        let p = B64.encode(claims.to_string());
        let input = format!("{h}.{p}");
        let sig = B64.encode(key.sign(input.as_bytes()).as_ref());
        format!("{input}.{sig}")
    }

    #[test]
    fn validates_rfc_and_oidc_backchannel_logout_claims_and_signature() {
        let key = Ed25519KeyPair::from_pkcs8(
            Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new())
                .unwrap()
                .as_ref(),
        )
        .unwrap();
        let other = Ed25519KeyPair::from_pkcs8(
            Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new())
                .unwrap()
                .as_ref(),
        )
        .unwrap();
        let jwk: CoreJsonWebKey = serde_json::from_value(json!({
            "kty": "OKP", "crv": "Ed25519", "use": "sig", "alg": "EdDSA", "kid": "k1",
            "x": B64.encode(key.public_key().as_ref())
        }))
        .unwrap();
        let now = unix_now();
        let header = json!({"alg": "EdDSA", "typ": "logout+jwt", "kid": "k1"});
        let base_claims = json!({
            "iss": "https://issuer.test",
            "aud": ["other-client", "test-client"],
            "iat": now,
            "exp": now + 900,
            "jti": "logout-1",
            "sub": "operator",
            "sid": "session-1",
            "events": { BACKCHANNEL_EVENT: {} }
        });
        let valid_raw = sign(&key, header.clone(), base_claims.clone());
        let parsed =
            parse_logout_token(&valid_raw, "https://issuer.test", "test-client", now).unwrap();
        assert_eq!(parsed.sub.as_deref(), Some("operator"));
        assert_eq!(parsed.sid.as_deref(), Some("session-1"));
        assert_eq!(parsed.replay_until, now + 900 + EXP_LEEWAY_SECS);
        assert!(verify_signature(&parsed, std::slice::from_ref(&jwk)));

        let forged = sign(&other, header.clone(), base_claims.clone());
        let forged =
            parse_logout_token(&forged, "https://issuer.test", "test-client", now).unwrap();
        assert!(!verify_signature(&forged, std::slice::from_ref(&jwk)));

        // Every required negative case per OIDC Back-Channel Logout 1.0 Section 2.6.
        for bad_header in [
            json!({"alg": "none", "typ": "logout+jwt"}),
            json!({"alg": "HS256", "typ": "logout+jwt"}),
            json!({"alg": "EdDSA", "typ": "at+jwt"}),
        ] {
            let token = sign(&key, bad_header, base_claims.clone());
            assert!(parse_logout_token(&token, "https://issuer.test", "test-client", now).is_err());
        }
        let mut with_nonce = base_claims.clone();
        with_nonce["nonce"] = json!("id-token-replay");
        let mut wrong_iss = base_claims.clone();
        wrong_iss["iss"] = json!("https://other.test");
        let mut wrong_aud = base_claims.clone();
        wrong_aud["aud"] = json!("other-client");
        let mut missing_events = base_claims.clone();
        missing_events.as_object_mut().unwrap().remove("events");
        let mut bad_event_val = base_claims.clone();
        bad_event_val["events"][BACKCHANNEL_EVENT] = json!(true);
        let mut no_sub_or_sid = base_claims.clone();
        no_sub_or_sid.as_object_mut().unwrap().remove("sub");
        no_sub_or_sid.as_object_mut().unwrap().remove("sid");
        let mut expired = base_claims.clone();
        expired["exp"] = json!(now - 120);
        let mut missing_exp = base_claims.clone();
        missing_exp.as_object_mut().unwrap().remove("exp");
        let mut distant_exp = base_claims.clone();
        distant_exp["exp"] = json!(now + MAX_EXP_HORIZON_SECS + 1);
        let mut future_iat = base_claims.clone();
        future_iat["iat"] = json!(now + 600);
        let mut no_jti = base_claims.clone();
        no_jti.as_object_mut().unwrap().remove("jti");

        for bad_claims in [
            with_nonce,
            wrong_iss,
            wrong_aud,
            missing_events,
            bad_event_val,
            no_sub_or_sid,
            expired,
            missing_exp,
            distant_exp,
            future_iat,
            no_jti,
        ] {
            let token = sign(&key, header.clone(), bad_claims);
            assert!(parse_logout_token(&token, "https://issuer.test", "test-client", now).is_err());
        }
        // Hour-long expiration within the 24h cap is accepted with full leeway retention.
        let mut hour_exp = base_claims;
        hour_exp["exp"] = json!(now + 3600);
        let parsed_hour = parse_logout_token(
            &sign(&key, header, hour_exp),
            "https://issuer.test",
            "test-client",
            now,
        )
        .unwrap();
        assert_eq!(parsed_hour.replay_until, now + 3600 + EXP_LEEWAY_SECS);
    }
}
