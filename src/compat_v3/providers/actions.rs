//! Provider option lookups and OAuth session actions. Only typed actions have
//! authority to choose a remote route. Values are projected from bounded native
//! HTTP responses and never leak credentials or raw tokens.
use super::{
    checks::{Service, service},
    edits::*,
    *,
};
use lists::providers::{
    arr::{PeerField, choices},
    get_json, tmdb_scoped,
};
use notify::transport::basic_auth;

fn upstream() -> Failure {
    Failure::new(StatusCode::BAD_GATEWAY)
}
fn label<'a>(v: &'a Value, secret_val: &str) -> Result<&'a str> {
    v.as_str()
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 512
                && !s.chars().any(char::is_control)
                && (secret_val.is_empty() || !s.contains(secret_val))
                && !s.contains("://")
        })
        .ok_or_else(upstream)
}
fn options(mut rows: Vec<Value>) -> Json<Value> {
    rows.sort_by_cached_key(|r| r["name"].as_str().unwrap_or_default().to_lowercase());
    Json(json!({"options":rows}))
}

fn list_oauth_view(auth: &lists::model::Authorization) -> Value {
    let mut out = json!({
        "state": auth.state,
        "connected": auth.state == lists::model::AuthorizationState::Connected,
        "method": auth.method,
        "expiresAt": auth.expires_at,
        "reason": auth.reason,
    });
    if let Some(session) = &auth.session {
        out["oauthUrl"] = json!(session.verification_url);
        out["userCode"] = json!(session.user_code);
        out["interval"] = json!(session.interval_seconds);
        out["sessionStatus"] = json!(session.status);
        out["sessionExpiresAt"] = json!(session.expires_at);
    }
    out
}

fn notify_oauth_view(auth: &notify::model::Authorization) -> Value {
    let mut out = json!({
        "state": auth.state,
        "connected": auth.state == notify::model::AuthorizationState::Connected,
        "method": auth.method,
        "expiresAt": auth.expires_at,
        "reason": auth.reason,
    });
    if let Some(session) = &auth.session {
        out["oauthUrl"] = json!(session.verification_url);
        out["userCode"] = json!(session.user_code);
        out["interval"] = json!(session.interval_seconds);
        out["sessionStatus"] = json!(session.status);
        out["sessionExpiresAt"] = json!(session.expires_at);
    }
    out
}

fn is_oauth_list(implementation: &str) -> bool {
    matches!(
        implementation,
        "TraktUserImport"
            | "TraktListImport"
            | "TraktPopularImport"
            | "TraktSmartListImport"
            | "PlexImport"
            | "SimklUserImport"
            | "MyAnimeListImport"
    )
}

fn is_tmdb_list(implementation: &str, tv: bool) -> bool {
    if tv {
        matches!(implementation, "TmdbAccountImport" | "TmdbListImport")
    } else {
        matches!(implementation, "TMDbUserImport" | "TMDbListImport")
    }
}

async fn importlist_arr(
    app: &Application,
    action: &str,
    d: &Arc<notify::dispatcher::Dispatcher>,
    mut input: Resource,
) -> Result {
    let field = match action {
        "getProfiles" => PeerField::Profiles,
        "getLanguageProfiles" if app.is_tv() => PeerField::LanguageProfiles,
        "getTags" => PeerField::Tags,
        "getRootFolders" => PeerField::Roots,
        _ => return Err(invalid()),
    };
    let store = lists::store::Store {
        db: app.db.clone(),
        key: d.store.key.clone(),
    };
    let old = if let Some(id) = input.id.filter(|id| *id > 0) {
        Some(list::owned(app, &store, id).await?)
    } else {
        None
    };
    input
        .name
        .get_or_insert_with(|| "Option lookup".to_string());
    let draft = list::draft(app, input, old.as_ref()).await?;
    let runtime = store
        .draft_runtime(&draft, old.map(|l| l.id))
        .await
        .map_err(Failure::native)?;
    let rows = choices(&d.transport, &runtime, field)
        .await
        .map_err(|_| upstream())?;
    Ok(Json(json!({"options":rows})))
}

async fn importlist_tmdb(
    app: &Application,
    action: &str,
    d: &Arc<notify::dispatcher::Dispatcher>,
    mut input: Resource,
) -> Result {
    let store = lists::store::Store {
        db: app.db.clone(),
        key: d.store.key.clone(),
    };
    let old = if let Some(id) = input.id.filter(|id| *id > 0) {
        Some(list::owned(app, &store, id).await?)
    } else {
        None
    };
    let has_token = input.fields.iter().any(|f| {
        matches!(f.name.as_str(), "accessToken" | "authToken")
            && f.value.as_str().is_some_and(|s| !s.is_empty())
    });
    if old.is_none() && !has_token {
        return Ok(Json(json!({"options":[]})));
    }
    input
        .name
        .get_or_insert_with(|| "Option lookup".to_string());
    let draft = list::draft(app, input, old.as_ref()).await?;
    let runtime = store
        .draft_runtime(&draft, old.map(|l| l.id))
        .await
        .map_err(Failure::native)?;
    let Some(token) = runtime.secret("access_token") else {
        return Ok(Json(json!({"options":[]})));
    };
    match action {
        "getLists" => {
            let Some(account) = runtime.text("account_id") else {
                return Ok(Json(json!({"options":[]})));
            };
            let items = tmdb_scoped::account_lists(&d.transport, account, token)
                .await
                .map_err(|_| upstream())?;
            let mut rows = Vec::with_capacity(items.len());
            for item in items {
                let raw_name = json!(item.name);
                let name = label(&raw_name, token)?;
                rows.push(json!({"id": item.id.to_string(), "name": name}));
            }
            Ok(options(rows))
        }
        "startOAuth" => {
            let request_token = tmdb_scoped::request_token(&d.transport, token)
                .await
                .map_err(|_| upstream())?;
            Ok(Json(json!({
                "oauthUrl": format!("https://www.themoviedb.org/auth/access?request_token={request_token}"),
                "requestToken": request_token,
            })))
        }
        _ => Err(invalid()),
    }
}

pub(super) async fn importlist(
    State(app): State<Application>,
    Path(action): Path<String>,
    dispatcher: Service,
    query: RawQuery,
    input: Input,
) -> Result {
    no_parameters(query)?;
    let input = body(input)?;
    let d = service(&app, dispatcher)?;
    let peer = if app.is_tv() {
        "SonarrImport"
    } else {
        "RadarrImport"
    };
    if input.implementation == peer {
        return importlist_arr(&app, &action, &d, input).await;
    }
    if is_tmdb_list(&input.implementation, app.is_tv())
        && matches!(action.as_str(), "getLists" | "startOAuth")
    {
        return importlist_tmdb(&app, &action, &d, input).await;
    }
    if is_oauth_list(&input.implementation)
        && matches!(
            action.as_str(),
            "startOAuth" | "getOAuthToken" | "checkOAuth"
        )
    {
        let id = input.id.filter(|id| *id > 0).ok_or_else(|| {
            Failure::because(
                StatusCode::BAD_REQUEST,
                "save_before_oauth",
                "Save the import list before starting or polling authorization",
                Some("id"),
            )
        })?;
        let store = lists::store::Store {
            db: app.db.clone(),
            key: d.store.key.clone(),
        };
        let old = list::owned(&app, &store, id).await?;
        let auth = if action == "startOAuth" {
            lists::authorization::start(&store, &d.transport, &old.id.to_string()).await
        } else {
            lists::authorization::poll(&store, &d.transport, &old.id.to_string()).await
        }
        .map_err(Failure::native)?;
        return Ok(Json(list_oauth_view(&auth)));
    }
    Err(invalid())
}

async fn resolve_notification_secret(
    app: &Application,
    d: &Arc<notify::dispatcher::Dispatcher>,
    mut input: Resource,
    field_name: &str,
    native_key: &str,
) -> Result<Option<String>> {
    let old = if let Some(id) = input.id.filter(|id| *id > 0) {
        Some(notification::lookup(app, &d.store, id).await?)
    } else {
        None
    };
    let supplied_blank = input
        .fields
        .iter()
        .all(|f| f.name != field_name || f.value.is_null() || f.value.as_str() == Some(""));
    if old.is_none() && supplied_blank {
        return Ok(None);
    }
    input
        .name
        .get_or_insert_with(|| "Option lookup".to_string());
    input.options.entry("onGrab".into()).or_insert(json!(false));
    let draft = notification::draft(app, input, old.as_ref(), d.script_allowlist())?;
    let stored_names: std::collections::BTreeSet<String> = old
        .as_ref()
        .map(|n| n.secrets_configured.iter().cloned().collect())
        .unwrap_or_default();
    let validated = notify::store::validate(&draft, &stored_names).map_err(Failure::native)?;
    if let Some(Some(secret_val)) = validated.secret_changes.get(native_key) {
        return Ok(Some(secret_val.clone()));
    }
    if let Some(old) = old {
        let c = app.db.connect().await?;
        if let Some(rt) = d
            .store
            .runtime(&c, &old.id.to_string())
            .await
            .map_err(Failure::native)?
            && let Some(secret_val) = rt.secrets.get(native_key)
        {
            return Ok(Some(secret_val.clone()));
        }
    }
    Ok(None)
}

pub(super) async fn notification(
    State(app): State<Application>,
    Path(action): Path<String>,
    dispatcher: Service,
    query: RawQuery,
    input: Input,
) -> Result {
    no_parameters(query)?;
    let input = body(input)?;
    let d = service(&app, dispatcher)?;
    if input.implementation == "PushBullet" && action == "getDevices" {
        let Some(key) = resolve_notification_secret(&app, &d, input, "apiKey", "api_key").await?
        else {
            return Ok(Json(json!({"devices":[]})));
        };
        let auth = basic_auth(&key, "");
        let data = get_json(
            &d.transport,
            "https://api.pushbullet.com/v2/devices".into(),
            &[("authorization", &auth)],
        )
        .await
        .map_err(|_| upstream())?;
        let mut result = vec![];
        for item in data["devices"]
            .as_array()
            .filter(|v| v.len() <= 1000)
            .ok_or_else(upstream)?
        {
            if item["nickname"]
                .as_str()
                .is_none_or(|s| s.trim().is_empty())
            {
                continue;
            }
            let name = label(&item["nickname"], &key)?;
            let id = label(&item["iden"], &key)?;
            if name.contains(&auth) || id.contains(&auth) {
                return Err(upstream());
            }
            result.push(json!({"id":id,"name":name}));
        }
        return Ok(options(result));
    }
    if input.implementation == "Pushcut" && action == "getNotifications" {
        let Some(key) = resolve_notification_secret(&app, &d, input, "apiKey", "api_key").await?
        else {
            return Ok(Json(json!({"options":[]})));
        };
        let data = get_json(
            &d.transport,
            "https://api.pushcut.io/v1/notifications".into(),
            &[("API-Key", &key)],
        )
        .await
        .map_err(|_| upstream())?;
        let mut result = vec![];
        for item in data
            .as_array()
            .filter(|v| v.len() <= 1000)
            .ok_or_else(upstream)?
        {
            let name = label(&item["title"], &key).or_else(|_| label(&item["id"], &key))?;
            let id = label(&item["id"], &key).unwrap_or(name);
            result.push(json!({"id":id,"name":name}));
        }
        return Ok(options(result));
    }
    if matches!(
        input.implementation.as_str(),
        "PlexServer" | "Trakt" | "Twitter"
    ) && matches!(
        action.as_str(),
        "startOAuth" | "getOAuthToken" | "checkOAuth"
    ) {
        let id = input.id.filter(|id| *id > 0).ok_or_else(|| {
            Failure::because(
                StatusCode::BAD_REQUEST,
                "save_before_oauth",
                "Save the notification before starting or polling authorization",
                Some("id"),
            )
        })?;
        let old = notification::owned(&app, &d.store, id).await?;
        let auth = if action == "startOAuth" {
            notify::authorization::start(&d.store, &d.transport, &old.id.to_string()).await
        } else {
            notify::authorization::poll(&d.store, &d.transport, &old.id.to_string()).await
        }
        .map_err(Failure::native)?;
        return Ok(Json(notify_oauth_view(&auth)));
    }
    Err(invalid())
}
