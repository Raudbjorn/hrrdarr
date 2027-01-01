//! Reconstruct connections only with the explicit provider opt-in. Never send or test them.
use super::*;
use crate::notifications::{
    catalog,
    model::{
        Field, FieldKind, ImplementationKind, MAX_NAME_BYTES, MAX_NOTIFICATIONS, MovieTriggers,
        NotificationInput, SettingValue, TvTriggers,
    },
    store,
};
use serde_json::{Value as Json, json};
use std::collections::BTreeSet;

const INVALID: ImportError = ImportError("invalid snapshot notification settings");

fn field_value(implementation: &str, field: &Field, value: Json, tv: bool) -> Result<Json> {
    match (implementation, field.name) {
        ("apprise", "notification_type") => Ok(json!(match value.as_i64() {
            Some(0) => "info",
            Some(1) => "success",
            Some(2) => "warning",
            Some(3) => "failure",
            _ => return Err(INVALID),
        })),
        ("apprise" | "ntfy", "tags") if value.is_array() => {
            let tags: Vec<String> = serde_json::from_value(value).map_err(|_| INVALID)?;
            Ok(Json::String(tags.join(",")))
        }
        ("webhook", "method") => match value.as_i64() {
            Some(1) => Ok(json!("POST")),
            Some(2) => Ok(json!("PUT")),
            _ => Err(INVALID),
        },
        (_, "headers") => {
            let mut lines = Vec::new();
            for pair in value.as_array().ok_or(INVALID)? {
                let key = pair["key"].as_str().ok_or(INVALID)?;
                let value = pair["value"].as_str().ok_or(INVALID)?;
                if key.is_empty() || key.contains([':', '\r', '\n']) || value.contains(['\r', '\n'])
                {
                    return Err(INVALID);
                }
                lines.push(format!("{key}: {value}"));
            }
            Ok(Json::String(lines.join("\n")))
        }
        ("discord", "grab_fields" | "import_fields" | "manual_interaction_fields") => {
            // Radarr inserts Tags before CustomFormats in its import enum.
            let names: &[&str] = match field.name {
                "grab_fields" => &[
                    "overview",
                    "rating",
                    "genres",
                    "quality",
                    "release_group",
                    "size",
                    "links",
                    "release",
                    "poster",
                    "fanart",
                    "indexer",
                    "custom_formats",
                    "custom_format_score",
                ],
                "import_fields" => &[
                    "overview",
                    "rating",
                    "genres",
                    "quality",
                    "video_codec,audio_codec",
                    "release_group",
                    "size",
                    "languages",
                    "subtitles",
                    "links",
                    "release",
                    "poster",
                    "fanart",
                    "custom_formats",
                    "custom_format_score",
                ],
                _ => &[
                    "overview",
                    "rating",
                    "genres",
                    "quality",
                    "release_group",
                    "size",
                    "links",
                    "release",
                    "poster",
                    "fanart",
                ],
            };
            let mut selected = Vec::new();
            for item in value.as_array().ok_or(INVALID)? {
                let mut n = usize::try_from(item.as_u64().ok_or(INVALID)?).map_err(|_| INVALID)?;
                if !tv && field.name == "import_fields" && n >= 13 {
                    if n == 13 {
                        return Err(INVALID);
                    }
                    n -= 1;
                }
                selected.push(*names.get(n).ok_or(INVALID)?);
            }
            Ok(Json::String(selected.join(",")))
        }
        ("telegram", "preview_link") if tv => Ok(json!(match value.as_i64() {
            Some(-1) => "none",
            Some(0) => "imdb",
            Some(2) => "tvmaze",
            Some(3) => "trakt",
            _ => return Err(INVALID),
        })),
        (_, "priority") if field.kind == FieldKind::Select && value.is_i64() => {
            Ok(Json::String(value.to_string()))
        }
        (
            _,
            "to" | "cc" | "bcc" | "devices" | "topics" | "recipients" | "receivers" | "device_ids"
            | "channel_tags" | "device_names",
        ) if value.is_array() => {
            let values: Vec<String> = serde_json::from_value(value).map_err(|_| INVALID)?;
            Ok(Json::String(values.join(", ")))
        }
        _ => Ok(value),
    }
}

fn draft(row: &Record, tv: bool, columns: &mut Vec<String>) -> Result<Option<NotificationInput>> {
    let implementation = text(row, "Implementation")?.to_ascii_lowercase();
    let name = match implementation.as_str() {
        "mediabrowser" => "media_browser",
        "plexserver" => "plex",
        "xbmc" => "kodi",
        "synologyindexer" => "synology_indexer",
        other => other,
    };
    let Some(schema) = catalog::find(name)
        .filter(|s| s.kind != ImplementationKind::Script && !matches!(name, "twitter" | "trakt"))
    else {
        columns.push("Implementation (not reconstructed)".into());
        return Ok(None);
    };
    let mut triggers = if tv {
        json!(TvTriggers::default())
    } else {
        json!(MovieTriggers::default())
    };
    for column in row.keys() {
        if matches!(
            column.as_str(),
            "Id" | "Name" | "Implementation" | "ConfigContract" | "Settings" | "Tags"
        ) {
            continue;
        }
        let source = if column == "OnDownload" {
            "OnImport"
        } else {
            column
        };
        if let Some((_, flag)) = triggers
            .as_object_mut()
            .unwrap()
            .iter_mut()
            .find(|(k, _)| k.replace('_', "").eq_ignore_ascii_case(source))
        {
            *flag = json!(boolean(row, column)? == 1);
        } else {
            columns.push(column.clone());
        }
    }
    let tags = providers::source_tags(row)?;
    let scope = json!({"triggers":triggers,"tag_ids":tags});
    let mut input = NotificationInput {
        name: text(row, "Name")?.into(),
        implementation: name.into(),
        enabled: false,
        settings: BTreeMap::new(),
        secrets: BTreeMap::new(),
        revision: None,
        tv: None,
        movies: None,
    };
    if tv {
        input.tv = Some(serde_json::from_value(scope).map_err(|_| INVALID)?);
    } else {
        input.movies = Some(serde_json::from_value(scope).map_err(|_| INVALID)?);
    }
    let fields = (schema.fields)();
    let settings: serde_json::Map<String, Json> =
        serde_json::from_str(text(row, "Settings")?).map_err(|_| INVALID)?;
    let mut unknown = false;
    if matches!(name, "media_browser" | "kodi" | "plex" | "signal") {
        let url = providers::notification_url(&settings)?;
        let field = if name == "signal" {
            "server_url"
        } else {
            "url"
        };
        input.settings.insert(field.into(), SettingValue::Text(url));
    }
    let links: &[&str] = if tv {
        &["imdb", "tvdb", "tvmaze", "trakt"]
    } else {
        &["tmdb", "imdb", "trakt"]
    };
    let implicit_tls = settings.get("port").and_then(Json::as_i64) == Some(465);
    for (key, value) in settings {
        let alias = match (name, key.as_str()) {
            (
                "media_browser" | "kodi" | "plex" | "signal",
                "host" | "port" | "useSsl" | "urlBase",
            ) => continue,

            ("signal" | "apprise", "authUsername") => "username",
            ("signal" | "apprise", "authPassword") => "password",
            ("signal", "receiverId") => "receivers",
            ("pushover", "apiKey") => "apiToken",
            ("pushsafer", "apiKey") => "privateKey",
            ("pushsafer", "deviceIds") => {
                let devices: Vec<String> = serde_json::from_value(value).map_err(|_| INVALID)?;
                match devices.as_slice() {
                    [] => (),
                    [device] => {
                        input
                            .settings
                            .insert("device".into(), SettingValue::Text(device.clone()));
                    }
                    _ => return Err(INVALID),
                }
                continue;
            }
            ("pushsafer", "sound" | "vibration" | "icon") if !value.is_null() => {
                let raw = value.as_str().ok_or(INVALID)?;
                if !raw.is_empty() {
                    input
                        .settings
                        .insert(key, SettingValue::Int(raw.parse().map_err(|_| INVALID)?));
                }
                continue;
            }
            ("gotify", "server") => "serverUrl",
            ("gotify", "includeSeriesPoster" | "includeMoviePoster") => "includePoster",
            ("sendgrid", "baseUrl") => {
                if value != "https://api.sendgrid.com/v3/" {
                    return Err(INVALID);
                }
                continue;
            }
            ("gotify" | "telegram" | "pushcut", "metadataLinks") => {
                let values: Vec<usize> = serde_json::from_value(value).map_err(|_| INVALID)?;
                if values.iter().any(|n| *n >= links.len()) {
                    return Err(INVALID);
                }
                for (index, link) in links.iter().enumerate() {
                    input.settings.insert(
                        format!("include_{link}"),
                        SettingValue::Bool(values.contains(&index)),
                    );
                }
                continue;
            }
            ("gotify", "preferredMetadataLink") => {
                let link = match value.as_i64() {
                    Some(-1) => "none",
                    Some(n) => links
                        .get(usize::try_from(n).map_err(|_| INVALID)?)
                        .ok_or(INVALID)?,
                    None => return Err(INVALID),
                };
                input
                    .settings
                    .insert("preferred_link".into(), SettingValue::Text(link.into()));
                continue;
            }
            ("telegram", "includeAppNameInTitle") => "includeAppName",
            ("telegram", "includeInstanceNameInTitle") => "includeInstanceName",
            ("telegram", "linkPreview") => "previewLink",
            ("email", "useEncryption") => {
                if value.as_i64() != Some(1) {
                    return Err(INVALID);
                }
                input.settings.insert(
                    "encryption".into(),
                    SettingValue::Text(if implicit_tls { "tls" } else { "starttls" }.into()),
                );
                continue;
            }
            _ => &key,
        };
        let Some(field) = fields
            .iter()
            .find(|f| f.name.replace('_', "").eq_ignore_ascii_case(alias))
        else {
            unknown = true;
            continue;
        };
        if value.is_null() {
            continue;
        }
        let value = field_value(name, field, value, tv)?;
        if field.secret {
            let secret = value.as_str().ok_or(INVALID)?;
            if !secret.is_empty()
                && input
                    .secrets
                    .insert(field.name.into(), Some(secret.into()))
                    .is_some()
            {
                return Err(INVALID);
            }
        } else if input
            .settings
            .insert(
                field.name.into(),
                serde_json::from_value(value).map_err(|_| INVALID)?,
            )
            .is_some()
        {
            return Err(INVALID);
        }
    }
    // Settings keys may themselves contain private values; report the category only.
    if unknown {
        columns.push("Settings (unsupported fields)".into());
    }
    Ok(Some(input))
}

pub(super) async fn write(
    c: &Connection,
    source: &Source,
    key: Option<&crate::providers::CredentialKey>,
    report: &mut Report,
) -> Result<()> {
    let Some(table) = source.tables.get("Notifications") else {
        return Ok(());
    };
    if table.rows.len() > MAX_NOTIFICATIONS {
        return Err(ImportError("snapshot exceeds notification limit"));
    }
    report.unsupported.retain(|u| u.table != "Notifications");
    let app = report.application.name();
    let tv = matches!(report.application, Application::Sonarr);
    let mut ids = BTreeSet::new();
    for row in &table.rows {
        let source_id = positive(row, "Id")?;
        if !ids.insert(source_id) {
            return Err(ImportError("duplicate source notification identity"));
        }
        let mut columns = Vec::new();
        let mut input = match draft(row, tv, &mut columns) {
            Ok(input) => input,
            Err(_) => {
                columns.push("Settings (invalid or unsupported; not reconstructed)".into());
                None
            }
        };
        if let Some(input) = input.as_mut() {
            let tags = match (&mut input.tv, &mut input.movies) {
                (Some(scope), None) => &mut scope.tag_ids,
                (None, Some(scope)) => &mut scope.tag_ids,
                _ => return Err(INVALID),
            };
            let mut mapped_all = true;
            for tag in tags {
                let mapped = c.query("SELECT t.id FROM snapshot_mappings m JOIN tags t ON t.id=m.destination_id WHERE m.application=? AND m.fingerprint=? AND m.destination_table='tags' AND m.source_id=? AND t.media_type=?",params![app,report.fingerprint.as_str(),*tag,if tv {"tv"} else {"movies"}]).await?.next().await?;
                let Some(mapped) = mapped else {
                    mapped_all = false;
                    break;
                };
                *tag = mapped.get(0)?;
            }
            if !mapped_all {
                columns.push("Tags (unmapped; not reconstructed)".into());
            } else {
                match store::validate(input, &BTreeSet::new()) {
                    Ok(mut v) => {
                        // UUIDv8 reserves a separate namespace from native UUIDv4 creations.
                        let identity =
                            format!("notifications:{app}:{}:{source_id}", report.fingerprint);
                        let digest =
                            ring::digest::digest(&ring::digest::SHA256, identity.as_bytes());
                        let id = uuid::Builder::from_custom_bytes(
                            digest.as_ref()[..16].try_into().unwrap(),
                        )
                        .into_uuid()
                        .to_string();
                        if c.query("SELECT 1 FROM notifications WHERE id=?", [id.as_str()])
                            .await?
                            .next()
                            .await?
                            .is_some()
                        {
                            report.duplicates += 1;
                        } else {
                            if c.query(
                                "SELECT 1 FROM notifications WHERE lower(name)=lower(?)",
                                [v.name.as_str()],
                            )
                            .await?
                            .next()
                            .await?
                            .is_some()
                            {
                                let suffix = format!(" ({app} {source_id} {})", &id[..8]);
                                v.name.truncate(
                                    v.name.floor_char_boundary(MAX_NAME_BYTES - suffix.len()),
                                );
                                v.name.push_str(&suffix);
                            }
                            store::Store::insert(c,key,&id,&v).await.map_err(|_| ImportError("notification import failed; check credential key, capacity and names"))?;
                            report.mapped += 1;
                        }
                    }
                    Err(_) => {
                        columns.push("Settings or triggers (unsupported; not reconstructed)".into())
                    }
                }
            }
        }
        if !columns.is_empty() {
            report.unsupported.push(Unsupported {
                table: "Notifications".into(),
                rows: 1,
                columns,
            });
        }
    }
    Ok(())
}
