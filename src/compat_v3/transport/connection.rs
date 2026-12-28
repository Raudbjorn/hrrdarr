//! Decode implementation-specific endpoints and local handoff folders.
use super::*;

pub(super) fn apply(
    settings: &mut Value,
    kind: Kind,
    key: &str,
    fields: &mut BTreeMap<String, Value>,
) -> Result<()> {
    if matches!(key, "torrentblackhole" | "usenetblackhole" | "pneumatic") {
        for (wire, name) in [
            ("torrentFolder", "handoff_folder"),
            ("nzbFolder", "handoff_folder"),
            ("watchFolder", "watch_folder"),
            ("strmFolder", "watch_folder"),
            ("saveMagnetFiles", "save_magnet_files"),
        ] {
            if let Some(v) = fields.remove(wire) {
                settings[name] = v
            }
        }
        if fields.remove("readOnly").is_some_and(|v| v != false)
            || fields
                .remove("magnetFileExtension")
                .is_some_and(|v| v != ".magnet")
        {
            return Err(invalid());
        }
        return Ok(());
    }
    if matches!(key, "freebox" | "tribler") {
        let (directory_name, category_name) = if key == "freebox" {
            ("destinationDirectory", "category")
        } else {
            ("tvDirectory", "tvCategory")
        };
        if let Some(directory) = fields.remove(directory_name) {
            settings["directory"] = if directory == "" {
                Value::Null
            } else {
                directory
            };
        }
        if settings["directory"].is_string() {
            if fields
                .get(category_name)
                .is_some_and(|v| !v.is_null() && v != "")
            {
                return Err(invalid());
            }
            fields.insert(category_name.into(), json!(key));
        }
    }
    if key == "tribler" {
        if let Some(hops) = fields.remove("anonymityLevel") {
            settings["anonymity_level"] = hops;
        }
        if let Some(safe) = fields.remove("safeSeeding") {
            settings["safe_seeding"] = safe;
        }
    }
    if key == "flood" && fields.contains_key("tags") && fields.contains_key("category") {
        return Err(invalid());
    }
    let previous = settings["endpoint"]
        .as_str()
        .map(url::Url::parse)
        .transpose()
        .map_err(|_| unavailable())?;
    let url = if kind == Kind::Indexer {
        let api_path = fields.remove("apiPath").filter(|v| !v.is_null());
        let Some(value) = fields.remove("baseUrl") else {
            return previous
                .filter(|_| api_path.is_none())
                .map(|_| ())
                .ok_or_else(invalid);
        };
        let raw = value.as_str().ok_or_else(invalid)?;
        // A withheld path stands for the stored one, which only an edit has.
        let (raw, withheld) = match raw.strip_suffix(MASK) {
            Some(origin) => (origin, true),
            None => (raw, api_path.as_ref().is_some_and(|path| path == MASK)),
        };
        if withheld {
            let same = url::Url::parse(raw).is_ok_and(|url| {
                previous
                    .as_ref()
                    .is_some_and(|old| old.origin() == url.origin())
            });
            return if same {
                Ok(())
            } else {
                Err(Failure::because(
                    StatusCode::BAD_REQUEST,
                    "endpoint_path_withheld",
                    "The endpoint path was withheld. Supply the full address.",
                    Some(if value.as_str() == Some(raw) {
                        "apiPath"
                    } else {
                        "baseUrl"
                    }),
                ))
            };
        }
        if raw.trim() != raw || raw.contains('\\') || raw.chars().any(char::is_control) {
            return Err(invalid());
        }
        let mut endpoint = url::Url::parse(raw).map_err(|_| invalid())?;
        let base = endpoint.path().trim_end_matches('/');
        // V3 specifies a site root. The native transport takes a complete endpoint.
        let suffix = match api_path.as_ref() {
            Some(value) => {
                let path = value.as_str().ok_or_else(invalid)?.trim_end_matches('/');
                if !path.starts_with('/')
                    || path[1..].split('/').any(|s| {
                        matches!(s, "" | "." | "..")
                            || !s
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b))
                    })
                {
                    return Err(invalid());
                }
                path
            }
            None if previous.is_some() => "",
            None if matches!(key, "newznab" | "torznab") && !base.is_empty() => "",
            None => providers::default_path(key),
        };
        if !base.ends_with(suffix) {
            endpoint.set_path(&format!("{base}{suffix}"));
        }
        endpoint
    } else {
        if key == "rqbit"
            && let Some(root) = fields.remove("downloadRoot")
        {
            settings["download_root"] = root
        }
        let mut client_path = None;
        if let Some((name, default)) = providers::client_path(key) {
            if let Some(value) = fields.remove(name).filter(|v| !v.is_null()) {
                let path = value.as_str().ok_or_else(invalid)?;
                let path = path.strip_prefix('/').unwrap_or(path);
                let path = path.strip_suffix('/').unwrap_or(path);
                if !path.is_empty()
                    && path.split('/').any(|part| {
                        matches!(part, "" | "." | "..")
                            || !part
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b))
                    })
                {
                    return Err(invalid());
                }
                // uTorrent's V3 base precedes /gui. Native endpoints already include it.
                let path = if key == "utorrent" {
                    if path.is_empty() {
                        default.to_owned()
                    } else {
                        format!("/{path}/gui")
                    }
                } else {
                    format!("/{path}")
                };
                if previous.as_ref().is_some_and(|old| {
                    old.path().trim_end_matches('/') != path.trim_end_matches('/')
                }) {
                    return Err(Failure::conflict(
                        "The stored URL path cannot be changed here; edit the client in hrrdarr",
                    ));
                }
                client_path = Some(path);
            } else {
                client_path = Some(default.to_owned());
            }
        }
        if key == "freebox" {
            client_path = Some("/api/v1".to_owned());
            if let Some(path) = fields.remove("apiUrl").filter(|v| !v.is_null()) {
                let path = path
                    .as_str()
                    .filter(|p| providers::freebox_version(p))
                    .ok_or_else(invalid)?;
                if previous.as_ref().is_some_and(|old| {
                    old.path().trim_end_matches('/') != path.trim_end_matches('/')
                }) {
                    return Err(Failure::conflict(
                        "The stored URL path cannot be changed here; edit the client in hrrdarr",
                    ));
                }
                client_path = Some(path.trim_end_matches('/').to_owned());
            }
        }
        let host = fields.remove("host");
        let port = fields.remove("port");
        let ssl = fields.remove("useSsl");
        if host.is_none() && port.is_none() && ssl.is_none() && previous.is_some() {
            return Ok(());
        }
        let host = host.as_ref().and_then(Value::as_str).ok_or_else(invalid)?;
        let port = port
            .as_ref()
            .and_then(|value| value.as_u64().or_else(|| value.as_str()?.parse().ok()))
            .and_then(|v| u16::try_from(v).ok())
            .filter(|v| *v > 0)
            .ok_or_else(invalid)?;
        let secure = match ssl {
            Some(v) => v.as_bool().ok_or_else(invalid)?,
            None if key == "nzbvortex" => {
                previous.as_ref().is_none_or(|url| url.scheme() == "https")
            }
            None => key == "freebox",
        };
        let mut url = url::Url::parse(if secure {
            "https://localhost"
        } else {
            "http://localhost"
        })
        .map_err(|_| invalid())?;
        if host.contains(['/', '@', '?', '#', '\\']) || host.chars().any(char::is_whitespace) {
            return Err(invalid());
        }
        url.set_host(Some(host)).map_err(|_| invalid())?;
        if !url
            .host_str()
            .is_some_and(|actual| actual.eq_ignore_ascii_case(host))
        {
            return Err(invalid());
        }
        url.set_port(Some(port)).map_err(|_| invalid())?;
        if previous.is_none()
            && let Some(path) = client_path
        {
            url.set_path(&path);
        }
        url
    };
    if let Some(old) = previous {
        if url != old && url.as_str() != format!("{}/", old.origin().ascii_serialization()) {
            return Err(Failure::conflict(
                "The stored address cannot be changed here; edit the client in hrrdarr",
            ));
        }
    } else {
        settings["endpoint"] = json!(url.as_str().trim_end_matches('/'));
    }
    Ok(())
}
