//! Mounted notification edits preserve credential bindings and isolate shared
//! multi-domain connections so one application can adjust only its own scope.
use super::{checks::Service, edits::*, *};
use notify::{
    model::{FieldKind, NotificationInput},
    store::Store,
};

pub(super) async fn lookup(app: &Application, store: &Store, id: i32) -> Result<Notification> {
    let expected = hash(app, id).await?;
    for n in store.list().await.map_err(Failure::native)? {
        if ids::digest(&("notification", n.id))? != expected {
            continue;
        }
        if (app.is_tv() && n.tv.is_none()) || (!app.is_tv() && n.movies.is_none()) {
            return Err(missing());
        }
        return Ok(n);
    }
    Err(missing())
}

pub(super) async fn owned(app: &Application, store: &Store, id: i32) -> Result<Notification> {
    let n = lookup(app, store, id).await?;
    if n.tv.is_some() && n.movies.is_some() {
        return Err(Failure::conflict(
            "This connection serves both series and movies; edit it in hrrdarr",
        ));
    }
    Ok(n)
}

fn triggers_active<T: serde::Serialize>(triggers: &T) -> bool {
    serde_json::to_value(triggers)
        .ok()
        .and_then(|v| v.as_object().cloned())
        .is_some_and(|obj| {
            obj.iter()
                .any(|(k, v)| k != "include_health_warnings" && v.as_bool() == Some(true))
        })
}

fn bound_fields(implementation: &str) -> &'static [&'static str] {
    match implementation {
        "email" => &["server", "port", "encryption", "username"],
        "webhook" | "kodi" | "media_browser" | "plex" => &["url"],
        "apprise" | "signal" | "gotify" | "ntfy" => &["server_url"],
        _ => &[],
    }
}

pub(super) fn draft(
    app: &Application,
    mut input: Resource,
    old: Option<&Notification>,
    script_allowlist: &[String],
) -> Result<NotificationInput> {
    let schemas = notify::catalog::schemas();
    let schema = schemas
        .iter()
        .find(|s| {
            s.domains.contains(&app.domain)
                && notification_contract(s.implementation)
                    .is_ok_and(|(key, _)| key == input.implementation)
        })
        .ok_or_else(invalid)?;
    let template = notification_item(app, schema, None)?;
    if old.is_some_and(|n| n.implementation != schema.implementation)
        || input
            .config_contract
            .is_some_and(|s| template["configContract"] != s)
    {
        return Err(invalid());
    }
    let mut settings = old.map(|n| n.settings.clone()).unwrap_or_default();
    let mut secrets = BTreeMap::new();
    let mut submitted = std::collections::BTreeSet::new();
    for f in input.fields {
        let name = match (schema.implementation, f.name.as_str()) {
            ("discord" | "slack", "webHookUrl") => "webhookUrl",
            ("discord", "avatar") => "avatarUrl",
            (_, name) => name,
        };
        let field = schema
            .fields
            .iter()
            .find(|e| camel(e.name) == name)
            .ok_or_else(invalid)?;
        if !submitted.insert(field.name) {
            return Err(invalid());
        }
        if f.value.is_null() && notification_control(schema.implementation, field.name).is_some() {
            continue;
        }
        if field.secret {
            if old.is_some() && (f.value.is_null() || is_masked(&f.value)) {
                continue;
            }
            secrets.insert(field.name.to_owned(), secret(f.value)?);
            continue;
        }
        let value = match field.name {
            "to" | "cc" | "bcc" if schema.implementation == "email" && f.value.is_array() => {
                let addresses: Vec<String> =
                    serde_json::from_value(f.value).map_err(Failure::value)?;
                SettingValue::Text(addresses.join(", "))
            }
            "method" if schema.implementation == "webhook" => SettingValue::Text(
                match f.value.as_i64() {
                    Some(1) => "POST",
                    Some(2) => "PUT",
                    _ => return Err(invalid()),
                }
                .into(),
            ),
            "priority" if field.kind == FieldKind::Select && f.value.is_i64() => {
                SettingValue::Text(f.value.to_string())
            }
            _ => serde_json::from_value(f.value).map_err(Failure::value)?,
        };
        settings.insert(field.name.to_owned(), value);
    }
    if schema.kind == ImplementationKind::Script {
        let path = match settings.get("path") {
            Some(SettingValue::Text(p)) => p.as_str(),
            _ => "",
        };
        if notify::script::check_allowed(path, script_allowlist).is_err() {
            return Err(Failure::because(
                StatusCode::BAD_REQUEST,
                "script_not_allowed",
                "Custom script path is not in the server allowlist",
                Some("path"),
            ));
        }
        if let Some(SettingValue::Text(args)) = settings.get("arguments")
            && notify::script::split_arguments(args).is_err()
        {
            return Err(invalid());
        }
    }
    if let Some(old) = old {
        let reused_secret = old
            .secrets_configured
            .iter()
            .any(|name| !secrets.contains_key(name));
        if reused_secret
            && bound_fields(schema.implementation)
                .iter()
                .any(|name| old.settings.get(*name) != settings.get(*name))
        {
            return Err(Failure::conflict(
                "This setting is tied to the stored credentials and cannot be changed here; edit the connection in hrrdarr",
            ));
        }
    }
    let warnings = old.is_some_and(|n| {
        if app.is_tv() {
            n.tv.as_ref()
                .is_some_and(|s| s.triggers.include_health_warnings)
        } else {
            n.movies
                .as_ref()
                .is_some_and(|s| s.triggers.include_health_warnings)
        }
    });
    // This modifier is projected separately from on*/supportsOn* pairs.
    let warnings = match input.options.remove("includeHealthWarnings") {
        // Health support comes from the same event table as the supportsOn* projection.
        Some(Value::Bool(v))
            if !v
                || notify::catalog::supports(
                    schema.implementation,
                    app.domain,
                    notify::events::EventKind::HealthIssue,
                ) =>
        {
            v
        }
        Some(_) => return Err(invalid()),
        None => warnings,
    };
    let mut triggers = json!({"include_health_warnings":warnings});
    let mut enabled = false;
    let mut any = false;
    for (key, supported) in template.as_object().ok_or_else(unavailable)? {
        let Some(suffix) = key.strip_prefix("supportsOn") else {
            continue;
        };
        let name = format!("on{suffix}");
        if input.options.remove(key).is_some_and(|v| v != *supported) {
            return Err(invalid());
        }
        let Some(v) = input.options.remove(&name) else {
            continue;
        };
        any = true;
        let flag = v.as_bool().ok_or_else(invalid)?;
        if flag && supported != true {
            return Err(invalid());
        }
        enabled |= flag;
        let mut native = String::new();
        for ch in name.chars() {
            if ch.is_ascii_uppercase() {
                native.push('_')
            }
            native.push(ch.to_ascii_lowercase())
        }
        if native == "on_download" {
            native = "on_import".to_string()
        }
        triggers[&native] = json!(flag);
    }
    if !any || !input.options.is_empty() {
        return Err(invalid());
    }
    let name = input.name.ok_or_else(invalid)?;
    let shared = old.is_some_and(|n| n.tv.is_some() && n.movies.is_some());
    if let Some(old) = old.filter(|_| shared) {
        if name != old.name || settings != old.settings || !secrets.is_empty() {
            return Err(Failure::conflict(
                "This connection serves both series and movies; shared settings must be edited in hrrdarr",
            ));
        }
        let sibling_active = if app.is_tv() {
            old.movies
                .as_ref()
                .is_some_and(|s| triggers_active(&s.triggers))
        } else {
            old.tv
                .as_ref()
                .is_some_and(|s| triggers_active(&s.triggers))
        };
        if !old.enabled && enabled && sibling_active {
            return Err(Failure::conflict(
                "This shared connection is disabled in hrrdarr and has triggers configured for the other library; edit or split it in hrrdarr",
            ));
        }
    }
    let scope = json!({"tag_ids":input.tags,"triggers":triggers});
    let mut result = NotificationInput {
        name,
        implementation: schema.implementation.into(),
        enabled: if shared {
            old.is_some_and(|n| n.enabled) || enabled
        } else {
            enabled
        },
        settings,
        secrets,
        tv: if shared && !app.is_tv() {
            old.and_then(|n| n.tv.clone())
        } else {
            None
        },
        movies: if shared && app.is_tv() {
            old.and_then(|n| n.movies.clone())
        } else {
            None
        },
        revision: old.map(|n| n.revision),
    };
    if app.is_tv() {
        result.tv = Some(serde_json::from_value(scope).map_err(Failure::value)?)
    } else {
        result.movies = Some(serde_json::from_value(scope).map_err(Failure::value)?)
    }
    Ok(result)
}

pub(super) async fn save(
    State(app): State<Application>,
    client: Client,
    dispatcher: Service,
    path: Option<Path<String>>,
    query: RawQuery,
    input: Input,
) -> Result<Response> {
    operation_flag(query, "forceSave")?;
    let input = body(input)?;
    let id = selected(path, &input)?;
    let store = Store {
        db: app.db.clone(),
        key: key(&app, client)?,
    };
    let allowlist = dispatcher
        .as_ref()
        .filter(|d| Arc::ptr_eq(&d.store.db, &app.db))
        .map_or(&[][..], |d| d.script_allowlist());
    let old = if let Some(id) = id {
        Some(lookup(&app, &store, id).await?)
    } else {
        None
    };
    let input = draft(&app, input, old.as_ref(), allowlist)?;
    let saved = match old {
        Some(n) => store.update(&n.id.to_string(), &input).await,
        None => store.create(&input).await,
    }
    .map_err(Failure::native)?;
    let wire = item_id(&app, "notification", saved.id).await?;
    let row = notifications(
        State(app.clone()),
        Some(Path(wire.to_string())),
        RawQuery(None),
    )
    .await?;
    super::saved(&app, "notification", id.is_some(), row)
}
pub(super) async fn remove(
    State(app): State<Application>,
    client: Client,
    Path(raw): Path<String>,
    query: RawQuery,
) -> Result {
    no_parameters(query)?;
    let store = Store {
        db: app.db.clone(),
        key: key(&app, client)?,
    };
    let n = owned(&app, &store, parse_id(&raw)?).await?;
    store
        .delete_revision(&n.id.to_string(), Some(n.revision))
        .await
        .map_err(Failure::native)?;
    Ok(Json(json!({})))
}
