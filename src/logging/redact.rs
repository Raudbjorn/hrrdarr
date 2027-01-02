//! Source-level secret redaction and control-character sanitization for all
//! structured application logs. Runs before any entry reaches memory, stderr,
//! or disk.
use std::borrow::Cow;

pub const REDACTED: &str = "[REDACTED]";
const MAX_FIELD_CHARS: usize = 2048;

const SENSITIVE_KEY_MARKERS: &[&str] = &[
    "apikey",
    "api_key",
    "api-key",
    "password",
    "passwd",
    "passkey",
    "passphrase",
    "secret",
    "token",
    "cookie",
    "authorization",
    "credential",
    "private_key",
    "session",
    "csrf",
    "bearer",
    "basic_auth",
    "signature",
];

const EXACT_SENSITIVE_KEYS: &[&str] = &["auth", "key", "pass", "pwd", "sid", "sig"];

const QUERY_SECRET_KEYS: &[&str] = &[
    "apikey",
    "api_key",
    "api-key",
    "x-api-key",
    "token",
    "access_token",
    "refresh_token",
    "id_token",
    "auth",
    "authorization",
    "password",
    "passwd",
    "pass",
    "pwd",
    "passkey",
    "secret",
    "client_secret",
    "key",
    "sid",
    "session",
    "cookie",
    "sig",
    "signature",
    "code",
];

const HEADER_SECRET_PREFIXES: &[&str] = &[
    "authorization:",
    "proxy-authorization:",
    "x-api-key:",
    "cookie:",
    "set-cookie:",
    "x-csrf-token:",
];

/// Returns true if a structured field key may carry secret or session material.
pub fn is_sensitive_key(key: &str) -> bool {
    let lower = key.trim().to_ascii_lowercase();
    EXACT_SENSITIVE_KEYS.contains(&lower.as_str())
        || SENSITIVE_KEY_MARKERS
            .iter()
            .any(|marker| lower.contains(marker))
}

/// Redacts a named structured field at the source.
pub fn redact_field(key: &str, value: &str) -> String {
    if is_sensitive_key(key) {
        return REDACTED.to_owned();
    }
    redact_text(value)
}

/// Sanitizes control characters/ANSI escapes, bounds length, and scrubs
/// embedded URL credentials, query secrets, auth schemes, headers, JSON fields,
/// and key=value secret assignments.
pub fn redact_text(input: &str) -> String {
    let clean = strip_controls_and_ansi(input);
    let step1 = redact_url_userinfo(&clean);
    let step2 = redact_query_params(&step1);
    let step3 = redact_header_lines(&step2);
    let step4 = redact_auth_schemes(&step3);
    let step5 = redact_json_secrets(&step4);
    let step6 = redact_kv_secrets(&step5);
    truncate_chars(&step6, MAX_FIELD_CHARS).into_owned()
}

fn truncate_chars(value: &str, max_chars: usize) -> Cow<'_, str> {
    if value.chars().count() <= max_chars {
        return Cow::Borrowed(value);
    }
    let mut out: String = value.chars().take(max_chars).collect();
    out.push_str("...");
    Cow::Owned(out)
}

fn strip_controls_and_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len().min(MAX_FIELD_CHARS + 32));
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for seq in chars.by_ref() {
                    if ('@'..='~').contains(&seq) {
                        break;
                    }
                }
            }
            continue;
        }
        if ch == '\r' || ch == '\n' || ch == '\t' {
            out.push(' ');
        } else if ch.is_control() {
            continue;
        } else {
            out.push(ch);
        }
    }
    out
}

fn redact_url_userinfo(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(idx) = rest.find("://") {
        let after_scheme = idx + 3;
        out.push_str(&rest[..after_scheme]);
        rest = &rest[after_scheme..];
        let auth_end = rest
            .find(|c: char| matches!(c, '/' | '?' | '#' | ' ' | '"' | '\'' | ')' | ','))
            .unwrap_or(rest.len());
        let authority = &rest[..auth_end];
        if let Some(at) = authority.rfind('@') {
            out.push_str(REDACTED);
            out.push_str(&authority[at..]);
        } else {
            out.push_str(authority);
        }
        rest = &rest[auth_end..];
    }
    out.push_str(rest);
    out
}

fn is_query_secret(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    QUERY_SECRET_KEYS.contains(&lower.as_str())
        || SENSITIVE_KEY_MARKERS
            .iter()
            .any(|marker| lower.contains(marker))
}

fn redact_query_params(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut pos = 0;
    while pos < bytes.len() {
        let b = bytes[pos];
        if b == b'?' || b == b'&' {
            out.push(b as char);
            pos += 1;
            let key_start = pos;
            while pos < bytes.len()
                && !matches!(
                    bytes[pos],
                    b'=' | b'&' | b'#' | b' ' | b'"' | b'\'' | b')' | b',' | b';'
                )
            {
                pos += 1;
            }
            let key = &input[key_start..pos];
            out.push_str(key);
            if pos < bytes.len() && bytes[pos] == b'=' {
                out.push('=');
                pos += 1;
                let val_start = pos;
                while pos < bytes.len()
                    && !matches!(
                        bytes[pos],
                        b'&' | b'#' | b' ' | b'"' | b'\'' | b')' | b',' | b';'
                    )
                {
                    pos += 1;
                }
                if !key.is_empty() && is_query_secret(key) {
                    out.push_str(REDACTED);
                } else {
                    out.push_str(&input[val_start..pos]);
                }
            }
        } else {
            let ch = input[pos..].chars().next().unwrap();
            out.push(ch);
            pos += ch.len_utf8();
        }
    }
    out
}

fn redact_header_lines(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let lower = input.to_ascii_lowercase();
    let mut pos = 0;
    while pos < input.len() {
        let rest_lower = &lower[pos..];
        let matched = HEADER_SECRET_PREFIXES
            .iter()
            .find(|prefix| rest_lower.starts_with(*prefix))
            .copied();
        let boundary_ok = pos == 0
            || input[..pos]
                .chars()
                .next_back()
                .is_some_and(|c| !c.is_ascii_alphanumeric() && c != '-' && c != '_');
        if let Some(prefix) = matched.filter(|_| boundary_ok) {
            out.push_str(&input[pos..pos + prefix.len()]);
            pos += prefix.len();
            while pos < input.len() && input.as_bytes()[pos] == b' ' {
                out.push(' ');
                pos += 1;
            }
            out.push_str(REDACTED);
            // Scrub through end of header value (delimited by newline/end; cookie headers may contain `;`).
            return out;
        }
        let ch = input[pos..].chars().next().unwrap();
        out.push(ch);
        pos += ch.len_utf8();
    }
    out
}

fn redact_auth_schemes(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let lower = input.to_ascii_lowercase();
    let mut pos = 0;
    while pos < input.len() {
        let boundary_ok = pos == 0
            || input[..pos]
                .chars()
                .next_back()
                .is_some_and(|c| !c.is_ascii_alphanumeric() && c != '_');
        let rest_lower = &lower[pos..];
        let scheme = ["bearer ", "basic "]
            .into_iter()
            .find(|s| rest_lower.starts_with(s));
        if let Some(scheme) = scheme.filter(|_| boundary_ok) {
            out.push_str(&input[pos..pos + scheme.len()]);
            pos += scheme.len();
            while pos < input.len() && input.as_bytes()[pos] == b' ' {
                out.push(' ');
                pos += 1;
            }
            let val_start = pos;
            while pos < input.len()
                && !matches!(
                    input.as_bytes()[pos],
                    b' ' | b',' | b';' | b'"' | b'\'' | b')' | b'}'
                )
            {
                pos += 1;
            }
            if pos > val_start {
                out.push_str(REDACTED);
            }
        } else {
            let ch = input[pos..].chars().next().unwrap();
            out.push(ch);
            pos += ch.len_utf8();
        }
    }
    out
}

fn consume_json_container(bytes: &[u8], start: usize) -> usize {
    let mut idx = start;
    let mut depth = 0usize;
    while idx < bytes.len() {
        match bytes[idx] {
            b'"' => {
                idx += 1;
                while idx < bytes.len() && bytes[idx] != b'"' {
                    if bytes[idx] == b'\\' && idx + 1 < bytes.len() {
                        idx += 2;
                    } else {
                        idx += 1;
                    }
                }
                if idx < bytes.len() {
                    idx += 1;
                }
            }
            b'{' | b'[' => {
                depth += 1;
                idx += 1;
            }
            b'}' | b']' => {
                idx += 1;
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return idx;
                }
            }
            _ => idx += 1,
        }
    }
    bytes.len()
}

fn redact_json_secrets(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut pos = 0;
    let bytes = input.as_bytes();
    while pos < bytes.len() {
        if bytes[pos] == b'"' {
            let start = pos;
            pos += 1;
            let key_start = pos;
            while pos < bytes.len() && bytes[pos] != b'"' {
                if bytes[pos] == b'\\' && pos + 1 < bytes.len() {
                    pos += 2;
                } else {
                    pos += 1;
                }
            }
            if pos >= bytes.len() {
                out.push_str(&input[start..]);
                break;
            }
            let key = &input[key_start..pos];
            pos += 1; // closing quote
            let mut look = pos;
            while look < bytes.len() && bytes[look].is_ascii_whitespace() {
                look += 1;
            }
            if look < bytes.len() && bytes[look] == b':' && is_sensitive_key(key) {
                look += 1;
                while look < bytes.len() && bytes[look].is_ascii_whitespace() {
                    look += 1;
                }
                out.push_str(&input[start..look]);
                if look < bytes.len() && bytes[look] == b'"' {
                    look += 1;
                    while look < bytes.len() && bytes[look] != b'"' {
                        if bytes[look] == b'\\' && look + 1 < bytes.len() {
                            look += 2;
                        } else {
                            look += 1;
                        }
                    }
                    if look < bytes.len() {
                        look += 1;
                    }
                    out.push('"');
                    out.push_str(REDACTED);
                    out.push('"');
                    pos = look;
                    continue;
                }
                if look < bytes.len() && matches!(bytes[look], b'{' | b'[') {
                    look = consume_json_container(bytes, look);
                    out.push('"');
                    out.push_str(REDACTED);
                    out.push('"');
                    pos = look;
                    continue;
                }
                let val_start = look;
                while look < bytes.len()
                    && !matches!(bytes[look], b',' | b'}' | b']' | b' ' | b'\t')
                {
                    look += 1;
                }
                let raw_val = &input[val_start..look];
                if raw_val == "null" {
                    out.push_str("null");
                } else if !raw_val.is_empty() {
                    out.push('"');
                    out.push_str(REDACTED);
                    out.push('"');
                }
                pos = look;
                continue;
            }
            out.push_str(&input[start..pos]);
        } else {
            let ch = input[pos..].chars().next().unwrap();
            out.push(ch);
            pos += ch.len_utf8();
        }
    }
    out
}

fn redact_kv_secrets(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut pos = 0;
    while pos < bytes.len() {
        let boundary_ok = pos == 0
            || matches!(
                bytes[pos - 1],
                b' ' | b',' | b';' | b'(' | b'[' | b'{' | b'\t'
            );
        if boundary_ok && (bytes[pos].is_ascii_alphabetic() || bytes[pos] == b'_') {
            let key_start = pos;
            while pos < bytes.len()
                && (bytes[pos].is_ascii_alphanumeric() || matches!(bytes[pos], b'_' | b'-'))
            {
                pos += 1;
            }
            let key = &input[key_start..pos];
            if pos < bytes.len() && bytes[pos] == b'=' && is_sensitive_key(key) {
                out.push_str(key);
                out.push('=');
                pos += 1;
                if pos < bytes.len() && matches!(bytes[pos], b'"' | b'\'') {
                    let quote = bytes[pos];
                    pos += 1;
                    while pos < bytes.len() && bytes[pos] != quote {
                        if bytes[pos] == b'\\' && pos + 1 < bytes.len() {
                            pos += 2;
                        } else {
                            pos += 1;
                        }
                    }
                    if pos < bytes.len() {
                        pos += 1;
                    }
                } else {
                    while pos < bytes.len()
                        && !matches!(bytes[pos], b' ' | b',' | b';' | b')' | b']' | b'}' | b'&')
                    {
                        pos += 1;
                    }
                }
                out.push_str(REDACTED);
                continue;
            }
            out.push_str(key);
            continue;
        }
        let ch = input[pos..].chars().next().unwrap();
        out.push(ch);
        pos += ch.len_utf8();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_keys_urls_headers_json_and_kv_secrets() {
        assert_eq!(redact_field("api_key", "super-secret"), REDACTED);
        assert_eq!(redact_field("password", "hunter2"), REDACTED);
        assert_eq!(redact_field("session_cookie", "SID=abc"), REDACTED);
        assert_eq!(redact_field("status", "200"), "200");

        let url =
            "https://admin:s3cr3t@indexer.example/api?t=search&ApiKey=KEY123&cat=5000&token=TOK456";
        let scrubbed = redact_text(url);
        assert!(!scrubbed.contains("admin"));
        assert!(!scrubbed.contains("s3cr3t"));
        assert!(!scrubbed.contains("KEY123"));
        assert!(!scrubbed.contains("TOK456"));
        assert!(
            scrubbed.contains(
                "indexer.example/api?t=search&ApiKey=[REDACTED]&cat=5000&token=[REDACTED]"
            )
        );

        let bearer = redact_text("upstream rejected Bearer eyJhbGciOiJIUzI1NiJ9.payload.sig");
        assert!(!bearer.contains("eyJhbGci"));
        assert!(bearer.contains("Bearer [REDACTED]"));

        let basic = redact_text("header Basic dXNlcjpwYXNz failed");
        assert!(!basic.contains("dXNlcjpwYXNz"));
        assert!(basic.contains("Basic [REDACTED]"));

        let cookie = redact_text("Cookie: SID=secret-cookie-123; theme=dark");
        assert!(!cookie.contains("secret-cookie-123"));
        assert!(cookie.contains("Cookie: [REDACTED]"));

        let json_body = r#"{"apiKey": "JSON_SECRET", "password":["ARRAY_SECRET","SECOND_SECRET"], "token": 987654, "secret": null, "auth": {"value": "NESTED_SECRET", "nested": ["a}b", {"k":"v"}]}, "name":"Safe"}"#;
        let scrubbed_json = redact_text(json_body);
        assert!(!scrubbed_json.contains("JSON_SECRET"));
        assert!(!scrubbed_json.contains("ARRAY_SECRET"));
        assert!(!scrubbed_json.contains("SECOND_SECRET"));
        assert!(!scrubbed_json.contains("987654"));
        assert!(!scrubbed_json.contains("NESTED_SECRET"));
        assert!(scrubbed_json.contains(r#""password":"[REDACTED]""#));
        assert!(scrubbed_json.contains(r#""auth": "[REDACTED]""#));
        assert!(scrubbed_json.contains(r#""token": "[REDACTED]""#));
        assert!(scrubbed_json.contains(r#""secret": null"#));
        assert!(scrubbed_json.contains(r#""name":"Safe""#));

        let truncated_json = redact_text(r#"{"password":["UNCLOSED_SECRET"#);
        assert!(!truncated_json.contains("UNCLOSED_SECRET"));
        assert!(truncated_json.contains(r#""password":"[REDACTED]""#));

        let kv = redact_text("failed sid=COOKIE_VAL password=\"QUOTED_PW\" code=timeout");
        assert!(!kv.contains("COOKIE_VAL"));
        assert!(!kv.contains("QUOTED_PW"));
        assert!(kv.contains("code=timeout"));
    }

    #[test]
    fn strips_control_chars_ansi_escapes_and_truncates_utf8_safely() {
        let injected = "ok\r\n2027-01-01|Error|forged\x1b[31mred\x1b[0m\0end";
        let cleaned = redact_text(injected);
        assert!(!cleaned.contains('\r'));
        assert!(!cleaned.contains('\n'));
        assert!(!cleaned.contains('\0'));
        assert!(!cleaned.contains('\x1b'));
        assert!(cleaned.contains("redend"));

        let wide = "\u{00e9}".repeat(MAX_FIELD_CHARS + 50);
        let truncated = redact_text(&wide);
        assert!(truncated.ends_with("..."));
        assert_eq!(truncated.chars().count(), MAX_FIELD_CHARS + 3);
    }
}
