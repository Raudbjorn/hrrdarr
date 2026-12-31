//! Sparse V3 edits preserve omitted native fields. Composite writes use one write
//! transaction. No wire value can select a different media scope or authorize cleanup.
use super::*;
use crate::{
    completed_download_handling as cdh, import_policy, naming as native, recycle_bin,
    revision_policy,
};
use libsql::{Connection, params};
use serde::de::DeserializeOwned;
type Fields = serde_json::Map<String, Value>;

fn field<T: DeserializeOwned>(values: &mut Fields, name: &str, current: T) -> Result<T> {
    match values.remove(name) {
        None => Ok(current),
        Some(value) => serde_json::from_value(value).map_err(Failure::value),
    }
}
fn unchanged<T: DeserializeOwned + PartialEq + Clone>(
    values: &mut Fields,
    key: &str,
    current: T,
) -> Result<()> {
    if field(values, key, current.clone())? != current {
        return Err(invalid());
    }
    Ok(())
}
fn complete(values: &Fields) -> Result<()> {
    if values.is_empty() {
        Ok(())
    } else {
        Err(invalid())
    }
}
fn native_error(error: impl IntoResponse) -> Failure {
    Failure::native(error)
}

pub(super) async fn host(
    State(app): State<Application>,
    operator: system::Confirmation,
    Path(raw): Path<String>,
    query: RawQuery,
    body: std::result::Result<Json<Fields>, JsonRejection>,
) -> Result<Response> {
    let state = system::backup_state(&app, operator, query)?;
    if parse_id(&raw)? != 1 {
        return Err(missing());
    }
    let Json(mut values) = body.map_err(Failure::json)?;
    unchanged(&mut values, "id", 1i32)?;
    let reference = values.contains_key("instanceName")
        && values.contains_key("backupInterval")
        && values.contains_key("backupRetention");
    for key in reference_fields(Section::Host, &app).keys() {
        values.remove(key);
    }
    if !values.contains_key("backupInterval") && !values.contains_key("backupRetention") {
        return Err(invalid());
    }
    let old = crate::backup::read_settings(&*app.db.connect().await?)
        .await
        .map_err(native_error)?;
    // Stock resources lack the native revision. Sparse edits must still supply it.
    let revision = match values.remove("backupRevision") {
        None if reference => old.revision,
        Some(value) => value.as_i64().filter(|r| *r > 0).ok_or_else(invalid)?,
        None => return Err(invalid()),
    };
    if old.revision != revision {
        return Err(Failure::conflict(
            "The backup settings changed since they were read; reload and try again",
        ));
    }
    let input = crate::backup::BackupSettingsUpdate {
        revision,
        folder: old.folder,
        interval_days: field(&mut values, "backupInterval", old.interval_days)?,
        retention_days: field(&mut values, "backupRetention", old.retention_days)?,
    };
    complete(&values)?;
    // Reuse the native revision check, folder checks and scheduling transaction.
    let Json(saved) = crate::backup::update_settings(state, Ok(Json(input)))
        .await
        .map_err(native_error)?;
    let location = format!("{}/api/v3/config/host/1", app.prefix());
    let view = host_view(
        &app,
        saved.revision,
        saved.interval_days,
        saved.retention_days,
    );
    Ok((
        StatusCode::ACCEPTED,
        [(axum::http::header::LOCATION, location)],
        Json(view),
    )
        .into_response())
}

pub(super) async fn update(
    State(app): State<Application>,
    Extension(section): Extension<Section>,
    Path(raw): Path<String>,
    query: RawQuery,
    body: std::result::Result<Json<Fields>, JsonRejection>,
) -> Result<(StatusCode, Json<Value>)> {
    no_arguments(query)?;
    if parse_id(&raw)? != 1 {
        return Err(missing());
    }
    let Json(mut values) = body.map_err(Failure::json)?;
    unchanged(&mut values, "id", 1i32)?;
    if values.is_empty() {
        return Err(invalid());
    }
    match section {
        Section::Naming => {
            save_naming(&app, values).await?;
            let saved = naming::settings(State(app), None, RawQuery(None)).await?;
            return Ok((StatusCode::OK, saved));
        }
        _ => {
            for key in reference_fields(section, &app).keys() {
                values.remove(key);
            }
            if values.is_empty() {
                let current =
                    settings(State(app), Extension(section), None, RawQuery(None)).await?;
                return Ok((StatusCode::ACCEPTED, current));
            }
            let c = app.db.connect().await?;
            let tx = c
                .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
                .await?;
            let result = apply(&tx, &app, section, &mut values)
                .await
                .and_then(|()| complete(&values));
            if let Err(error) = result {
                tx.rollback().await?;
                return Err(error);
            }
            tx.commit().await?;
        }
    }
    let status = match section {
        Section::Usability | Section::Downloads | Section::Media => StatusCode::ACCEPTED,
        _ => StatusCode::OK,
    };
    let saved = settings(State(app), Extension(section), None, RawQuery(None)).await?;
    Ok((status, saved))
}

fn valid_chmod_folder(mode: &str) -> bool {
    (3..=4).contains(&mode.len()) && mode.bytes().all(|b| matches!(b, b'0'..=b'7'))
}

fn valid_chown_group_name(s: &str) -> bool {
    if s.is_empty() || s.len() > 256 || s.starts_with('-') {
        return false;
    }
    if s.bytes().all(|b| b.is_ascii_digit()) {
        return s.parse::<u32>().is_ok();
    }
    s.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

fn validate_chown_group(value: Value) -> Result<Option<String>> {
    match value {
        Value::Null => Ok(None),
        Value::String(s) if s.is_empty() => Ok(None),
        Value::String(s) if valid_chown_group_name(&s) => Ok(Some(s)),
        _ => Err(invalid()),
    }
}

fn parse_file_date(tv: bool, raw: &str) -> Result<&'static str> {
    match (tv, raw) {
        (_, "none") => Ok("none"),
        (true, "localAirDate") => Ok("local_air_date"),
        (true, "utcAirDate") => Ok("utc_air_date"),
        (false, "cinemas") => Ok("cinemas"),
        (false, "release") => Ok("release"),
        _ => Err(invalid()),
    }
}

async fn apply(c: &Connection, app: &Application, section: Section, v: &mut Fields) -> Result<()> {
    let domain = app.domain;
    match section {
        Section::Downloads | Section::Media => {
            let old = import_policy::read(c, domain).await.map_err(native_error)?;
            let mut policy = import_policy::Update {
                revision: old.revision,
                download_client_working_folders: old.download_client_working_folders.clone(),
                skip_free_space_check_when_importing: old.skip_free_space_check_when_importing,
                minimum_free_space_mib: old.minimum_free_space_mib,
                use_hardlinks: old.use_hardlinks,
                import_extra_files: old.import_extra_files,
                extra_file_extensions: old.extra_file_extensions.clone(),
            };
            let mut media_extras_update: Option<(bool, String, Option<String>, String, bool)> =
                None;
            if matches!(section, Section::Downloads) {
                policy.download_client_working_folders = field(
                    v,
                    "downloadClientWorkingFolders",
                    policy.download_client_working_folders,
                )?;
                if v.contains_key("enableCompletedDownloadHandling") {
                    let current = cdh::read(c, domain).await.map_err(native_error)?;
                    let enabled = field(v, "enableCompletedDownloadHandling", current.enabled)?;
                    cdh::set(c, domain, enabled, true, current.revision, true)
                        .await
                        .map_err(native_error)?;
                }
            } else {
                policy.skip_free_space_check_when_importing = field(
                    v,
                    "skipFreeSpaceCheckWhenImporting",
                    policy.skip_free_space_check_when_importing,
                )?;
                policy.minimum_free_space_mib = field(
                    v,
                    "minimumFreeSpaceWhenImporting",
                    policy.minimum_free_space_mib,
                )?;
                policy.use_hardlinks = field(v, "copyUsingHardlinks", policy.use_hardlinks)?;
                policy.import_extra_files =
                    field(v, "importExtraFiles", policy.import_extra_files)?;
                policy.extra_file_extensions =
                    field(v, "extraFileExtensions", policy.extra_file_extensions)?;
                if app.is_tv() && v.contains_key("userRejectedExtensions") {
                    let extensions = field(v, "userRejectedExtensions", String::new())?;
                    if extensions.len() > 1024 || extensions.chars().any(char::is_control) {
                        return Err(invalid());
                    }
                    c.execute(
                        "UPDATE tv_rejected_extensions SET extensions=?",
                        [extensions],
                    )
                    .await?;
                }
                let (old_perms, old_chmod, old_chown_str, old_file_date) =
                    super::read_media_extras(c, app.media()).await?;
                let old_chown = (!old_chown_str.is_empty()).then_some(old_chown_str);
                let unmonitor = field(
                    v,
                    super::unmonitor_key(app.is_tv()),
                    old.unmonitor_deleted_files,
                )?;
                let new_perms = field(v, "setPermissionsLinux", old_perms)?;
                let new_chmod = field(v, "chmodFolder", old_chmod.clone())?;
                if !valid_chmod_folder(&new_chmod) {
                    return Err(invalid());
                }
                let new_chown = match v.remove("chownGroup") {
                    None => old_chown.clone(),
                    Some(raw) => validate_chown_group(raw)?,
                };
                let new_file_date = match v.remove("fileDate") {
                    None => old_file_date.clone(),
                    Some(raw) => {
                        parse_file_date(app.is_tv(), raw.as_str().ok_or_else(invalid)?)?.to_owned()
                    }
                };
                if new_perms != old_perms
                    || new_chmod != old_chmod
                    || new_chown != old_chown
                    || new_file_date != old_file_date
                    || unmonitor != old.unmonitor_deleted_files
                {
                    media_extras_update =
                        Some((new_perms, new_chmod, new_chown, new_file_date, unmonitor));
                }
                if let Some(mode) = v.remove("downloadPropersAndRepacks") {
                    use revision_policy::Mode;
                    let mode = match mode.as_str() {
                        Some("preferAndUpgrade") => Mode::PreferAndUpgrade,
                        Some("doNotUpgrade") => Mode::DoNotUpgrade,
                        Some("doNotPrefer") => Mode::DoNotPrefer,
                        _ => return Err(invalid()),
                    };
                    let current = revision_policy::read(c, domain)
                        .await
                        .map_err(native_error)?;
                    revision_policy::set(c, domain, mode, current.revision, true)
                        .await
                        .map_err(native_error)?;
                }
                // Filesystem ownership and cleanup are configured in the native editor.
                let bin = recycle_bin::read(c, domain).await.map_err(native_error)?;
                unchanged(v, "recycleBin", bin.path)?;
                unchanged(v, "recycleBinCleanupDays", bin.cleanup_days)?;
            }
            let base_changed = policy.download_client_working_folders
                != old.download_client_working_folders
                || policy.skip_free_space_check_when_importing
                    != old.skip_free_space_check_when_importing
                || policy.minimum_free_space_mib != old.minimum_free_space_mib
                || policy.use_hardlinks != old.use_hardlinks
                || policy.import_extra_files != old.import_extra_files
                || policy.extra_file_extensions != old.extra_file_extensions;
            if base_changed {
                import_policy::set(c, domain, &policy, true)
                    .await
                    .map_err(native_error)?;
            }
            if let Some((perms, chmod, chown, file_date, unmonitor)) = media_extras_update {
                let sql = if base_changed {
                    "UPDATE import_policies SET set_permissions_linux=?,chmod_folder=?,chown_group=?,file_date=?,unmonitor_deleted_files=? WHERE media_type=?"
                } else {
                    "UPDATE import_policies SET set_permissions_linux=?,chmod_folder=?,chown_group=?,file_date=?,unmonitor_deleted_files=?,revision=revision+1,locally_edited=1 WHERE media_type=?"
                };
                c.execute(
                    sql,
                    params![
                        i64::from(perms),
                        chmod,
                        chown,
                        file_date,
                        unmonitor,
                        app.media()
                    ],
                )
                .await?;
            }
        }
        Section::Metadata if !app.is_tv() => {
            let country = v.remove("certificationCountry").ok_or_else(invalid)?;
            let value = country
                .as_str()
                .filter(|s| {
                    matches!(
                        *s,
                        "au" | "br"
                            | "ca"
                            | "fr"
                            | "de"
                            | "gb"
                            | "in"
                            | "ie"
                            | "it"
                            | "nz"
                            | "ro"
                            | "es"
                            | "us"
                    )
                })
                .ok_or_else(invalid)?;
            if c.execute(
                "UPDATE movie_certification_settings SET country=? WHERE id=1",
                [value],
            )
            .await?
                != 1
            {
                return Err(unavailable());
            }
            crate::library::advance_ui_revision(c)
                .await
                .map_err(native_error)?;
        }
        Section::Lists => {
            let (level, tag, active) = list_settings(c, app).await?;
            let level = field(v, "listSyncLevel", level)?;
            // All library mutations require native per-list preview and consent.
            if !matches!(level.as_str(), "disabled" | "logOnly") {
                return Err(invalid());
            }
            let tag = if app.is_tv() {
                field(v, "listSyncTag", tag)?
            } else {
                0
            };
            complete(v)?;
            if active {
                return Err(Failure::conflict(
                    "An import list cleanup policy is active; change list cleaning in hrrdarr",
                ));
            }
            if tag < 0
                || (tag > 0
                    && c.query(
                        "SELECT 1 FROM tags WHERE id=? AND media_type='tv'",
                        [i64::from(tag)],
                    )
                    .await?
                    .next()
                    .await?
                    .is_none())
            {
                return Err(invalid());
            }
            c.execute(
                "UPDATE v3_import_list_settings SET level=?,tag_id=nullif(?,0) WHERE media_type=?",
                params![level, i64::from(tag), app.media()],
            )
            .await?;
        }
        Section::Usability => {
            unchanged(v, "uiLanguage", ui_language_id(c, domain).await?)?;
            let mode = v
                .remove("enableColorImpairedMode")
                .and_then(|v| v.as_bool())
                .ok_or_else(invalid)?;
            if c.execute(
                "UPDATE ui_accessibility_settings SET color_impaired=? WHERE media_type=?",
                params![mode, app.media()],
            )
            .await?
                != 1
            {
                return Err(unavailable());
            }
            crate::library::advance_ui_revision(c)
                .await
                .map_err(native_error)?;
        }
        Section::Indexers => {
            use crate::providers::indexer_options;
            let mut options = indexer_options::read(c, domain)
                .await
                .map_err(native_error)?;
            let before = v.len();
            options.minimum_age_minutes = field(v, "minimumAge", options.minimum_age_minutes)?;
            options.retention_days = field(v, "retention", options.retention_days)?;
            options.maximum_size_mib = field(v, "maximumSize", options.maximum_size_mib)?;
            if !app.is_tv() {
                options.prefer_indexer_flags =
                    field(v, "preferIndexerFlags", options.prefer_indexer_flags)?;
                options.allow_hardcoded_subs =
                    field(v, "allowHardcodedSubs", options.allow_hardcoded_subs)?;
                options.whitelisted_hardcoded_subs = field(
                    v,
                    "whitelistedHardcodedSubs",
                    options.whitelisted_hardcoded_subs,
                )?;
                if v.contains_key("availabilityDelay") {
                    let days: i32 = field(v, "availabilityDelay", 0)?;
                    if !(-365..=365).contains(&days) {
                        return Err(invalid());
                    }
                    let old = crate::delay_profiles::catalog(c, domain)
                        .await
                        .map_err(native_error)?;
                    if days != old.availability_delay_days.unwrap_or(0) {
                        if old.availability_delay_days.is_none() {
                            crate::delay_profiles::write_legacy(
                                c,
                                domain,
                                &crate::search::ReleasePolicy {
                                    torrent_delay_minutes: 0,
                                    usenet_delay_minutes: 0,
                                    availability_delay_days: days,
                                },
                            )
                            .await
                            .map_err(native_error)?;
                        } else {
                            c.execute("UPDATE release_delay_policies SET availability_delay_days=? WHERE media_type='movies'",[days]).await?;
                            crate::delay_profiles::bump(c, domain, old.revision, true, true)
                                .await
                                .map_err(native_error)?;
                        }
                    }
                }
            }
            if v.len() != before {
                indexer_options::save(c, domain, &mut options)
                    .await
                    .map_err(native_error)?;
            }
            // Only active schedules participate, with those that an edit switched off and the worker
            // renews. A paused one stays paused. Never bind, reactivate or replace a provider.
            let Some(raw) = v.remove("rssSyncInterval") else {
                return Ok(());
            };
            let minutes = raw
                .as_i64()
                .filter(|n| (0..=1440).contains(n))
                .ok_or_else(invalid)?;
            let seconds = if minutes == 0 {
                0
            } else {
                (minutes * 60).max(i64::from(crate::commands::rss::MIN_INTERVAL_SECONDS))
            };
            // Compare the effective cadence so repeated short intervals are idempotent.
            if super::rss_minutes(c, app).await? == Some(seconds / 60) {
                return Ok(());
            }
            let t = crate::commands::now().map_err(|_| unavailable())?;
            let changed=c.execute("UPDATE rss_schedules SET enabled=CASE WHEN ?1=0 THEN 0 ELSE enabled END,error_code=CASE WHEN ?1=0 AND error_code='provider_changed' THEN NULL ELSE error_code END,interval_seconds=CASE WHEN ?1=0 THEN interval_seconds ELSE ?1 END,next_run_at=CASE WHEN ?1=0 OR interval_seconds=?1 THEN next_run_at ELSE ?2+?1 END,revision=revision+1 WHERE media_type=?3 AND (enabled=1 OR error_code='provider_changed')",params![seconds,t,app.media()]).await?;
            if changed == 0 && minutes > 0 {
                return Err(Failure::conflict(
                    "No RSS schedule is active to change; set one up in hrrdarr first",
                ));
            }
            // Schedules that the worker adds later follow the same choice.
            c.execute("INSERT INTO rss_sync_defaults(media_type,interval_seconds) VALUES(?,?) ON CONFLICT(media_type) DO UPDATE SET interval_seconds=excluded.interval_seconds",params![app.media(),seconds]).await?;
            crate::health::indexer_configuration_changed(c, domain)
                .await
                .map_err(native_error)?;
        }
        _ => return Err(invalid()),
    }
    Ok(())
}

async fn save_naming(app: &Application, mut values: Fields) -> Result<()> {
    let v = &mut values;
    if app.is_tv() {
        let s = native::tv_config(app.db.clone())
            .await
            .map_err(Failure::native)?;
        let colon = match v.remove("colonReplacementFormat") {
            None => s.colon_replacement,
            Some(n) => {
                n.as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .and_then(|i| naming::COLON.get(i))
                    .ok_or_else(invalid)?
                    .0
            }
        };
        let update = native::TvNamingUpdate {
            revision: s.revision,
            rename_enabled: field(v, "renameEpisodes", s.rename_enabled)?,
            replace_illegal_characters: field(
                v,
                "replaceIllegalCharacters",
                s.replace_illegal_characters,
            )?,
            colon_replacement: colon,
            custom_colon_replacement: field(
                v,
                "customColonReplacementFormat",
                s.custom_colon_replacement,
            )?,
            standard_episode_format: field(v, "standardEpisodeFormat", s.standard_episode_format)?,
            daily_episode_format: field(v, "dailyEpisodeFormat", s.daily_episode_format)?,
            anime_episode_format: field(v, "animeEpisodeFormat", s.anime_episode_format)?,
            series_folder_format: field(v, "seriesFolderFormat", s.series_folder_format)?,
            season_folder_format: field(v, "seasonFolderFormat", s.season_folder_format)?,
            specials_folder_format: field(v, "specialsFolderFormat", s.specials_folder_format)?,
            multi_episode_style: field(v, "multiEpisodeStyle", s.multi_episode_style)?,
        };
        complete(v)?;
        native::save_tv_config(app.db.clone(), update)
            .await
            .map_err(Failure::native)
    } else {
        let s = native::movie_config(app.db.clone())
            .await
            .map_err(Failure::native)?;
        let colon = match v.remove("colonReplacementFormat") {
            None if s.colon_replacement != native::ColonReplacement::Custom => s.colon_replacement,
            Some(name) => {
                naming::COLON
                    .iter()
                    .find(|(colon, label)| {
                        *colon != native::ColonReplacement::Custom && Some(*label) == name.as_str()
                    })
                    .ok_or_else(invalid)?
                    .0
            }
            _ => return Err(invalid()),
        };
        let update = native::MovieNamingUpdate {
            revision: s.revision,
            rename_enabled: field(v, "renameMovies", s.rename_enabled)?,
            replace_illegal_characters: field(
                v,
                "replaceIllegalCharacters",
                s.replace_illegal_characters,
            )?,
            colon_replacement: colon,
            custom_colon_replacement: s.custom_colon_replacement,
            standard_movie_format: field(v, "standardMovieFormat", s.standard_movie_format)?,
            movie_folder_format: field(v, "movieFolderFormat", s.movie_folder_format)?,
        };
        complete(v)?;
        native::save_movie_config(app.db.clone(), update)
            .await
            .map_err(Failure::native)
    }
}
