//! Decode implementation-specific endpoints and local handoff folders.
use super::*;

pub(super) fn apply(
    settings: &mut Value,
    kind: Kind,
    key: &str,
    fields: &mut BTreeMap<String, Value>,
    inherits_secret: bool,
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
        if key == "torrentblackhole" {
            if let Some(v) = fields.remove("readOnly")
                && !v.is_null()
            {
                settings["read_only"] = v;
            }
            if let Some(v) = fields.remove("magnetFileExtension")
                && !v.is_null()
            {
                settings["magnet_file_extension"] = v;
            }
        } else if fields.remove("readOnly").is_some()
            || fields.remove("magnetFileExtension").is_some()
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
            // Site-only indexer forms omit their fixed API suffix on reads.
            None if previous.is_some()
                && (!base.is_empty() || matches!(key, "newznab" | "torznab")) =>
            {
                ""
            }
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
            settings["download_root"] = if root == "" { Value::Null } else { root };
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
                client_path = Some(path);
            }
        }
        if key == "freebox"
            && let Some(path) = fields.remove("apiUrl").filter(|v| !v.is_null())
        {
            let path = path
                .as_str()
                .filter(|p| providers::freebox_version(p))
                .ok_or_else(invalid)?;
            client_path = Some(path.trim_end_matches('/').to_owned());
        }
        let host = fields.remove("host");
        let port = fields.remove("port");
        let ssl = fields.remove("useSsl");
        let old = previous.as_ref();
        let host = match &host {
            Some(value) => value.as_str(),
            None => old.and_then(url::Url::host_str),
        }
        .ok_or_else(invalid)?;
        let port = match port {
            Some(value) => value
                .as_u64()
                .or_else(|| value.as_str()?.parse().ok())
                .and_then(|v| u16::try_from(v).ok()),
            None => old.and_then(url::Url::port_or_known_default),
        }
        .filter(|v| *v > 0)
        .ok_or_else(invalid)?;
        let secure = match ssl {
            Some(v) => v.as_bool().ok_or_else(invalid)?,
            None => old.map_or(matches!(key, "freebox" | "nzbvortex"), |url| {
                url.scheme() == "https"
            }),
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
        // A private proxy path omitted from the form belongs only to its original origin.
        if let Some(path) = client_path.as_deref() {
            url.set_path(path);
        } else if old.is_some_and(|old| old.origin() == url.origin()) {
            return Ok(());
        } else if key == "freebox" {
            url.set_path("/api/v1");
        } else if let Some((_, default)) = providers::client_path(key) {
            url.set_path(default);
        }
        url
    };
    if let Some(old) = previous {
        if url.as_str().trim_end_matches('/') == old.as_str().trim_end_matches('/') {
            return Ok(());
        }
        if inherits_secret {
            return Err(Failure::conflict(
                "Supply new credentials when changing the provider address",
            ));
        }
    }
    settings["endpoint"] = json!(url.as_str().trim_end_matches('/'));
    Ok(())
}
