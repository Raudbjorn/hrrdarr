//! V3 access operations are fixed to a single application mount.
mod naming;
mod save;
use super::*;
use axum::{
    extract::{DefaultBodyLimit, Path, RawQuery, rejection::JsonRejection},
    routing::MethodRouter,
};

pub(super) fn routes(domain: MediaDomain) -> Vec<(&'static str, MethodRouter<Application>)> {
    let mut routes = vec![
        ("/api/v3/config/naming", get(naming::settings)),
        (
            "/api/v3/config/naming/{id}",
            get(naming::settings)
                .put(save::update)
                .layer::<_, std::convert::Infallible>(Extension(Section::Naming))
                .layer(DefaultBodyLimit::max(32768)),
        ),
        ("/api/v3/config/naming/examples", get(naming::examples)),
        ("/api/v3/localization", get(localization)),
        ("/api/v3/localization/language", get(locale)),
        ("/api/v3/system/backup", get(system::backups)),
        ("/api/v3/system/task", get(system::tasks)),
        ("/api/v3/system/task/{id}", get(system::tasks)),
    ];
    for (section, list, detail) in [
        (
            Section::Host,
            "/api/v3/config/host",
            "/api/v3/config/host/{id}",
        ),
        (
            Section::Usability,
            "/api/v3/config/ui",
            "/api/v3/config/ui/{id}",
        ),
        (
            Section::Downloads,
            "/api/v3/config/downloadclient",
            "/api/v3/config/downloadclient/{id}",
        ),
        (
            Section::Media,
            "/api/v3/config/mediamanagement",
            "/api/v3/config/mediamanagement/{id}",
        ),
        (
            Section::Lists,
            "/api/v3/config/importlist",
            "/api/v3/config/importlist/{id}",
        ),
        (
            Section::Indexers,
            "/api/v3/config/indexer",
            "/api/v3/config/indexer/{id}",
        ),
    ] {
        routes.push((list, get(settings).layer(Extension(section))));
        let resource = if matches!(section, Section::Host) {
            get(settings).put(save::host)
        } else {
            get(settings).put(save::update)
        };
        routes.push((
            detail,
            resource
                .layer::<_, std::convert::Infallible>(Extension(section))
                .layer(DefaultBodyLimit::max(32768)),
        ));
    }
    if domain == MediaDomain::Movies {
        routes.push((
            "/api/v3/config/metadata",
            get(settings).layer(Extension(Section::Metadata)),
        ));
        routes.push((
            "/api/v3/config/metadata/{id}",
            get(settings)
                .put(save::update)
                .layer::<_, std::convert::Infallible>(Extension(Section::Metadata))
                .layer(DefaultBodyLimit::max(32768)),
        ));
    }
    if domain == MediaDomain::Tv {
        routes.extend([
            ("/api/v3/localization/{id}", get(localization)),
            (
                "/api/v3/languageprofile",
                get(profile_list)
                    .post(echo)
                    .layer(DefaultBodyLimit::max(65536)),
            ),
            ("/api/v3/languageprofile/schema", get(profile)),
            (
                "/api/v3/languageprofile/{id}",
                get(profile)
                    .put(echo)
                    .delete(remove)
                    .layer(DefaultBodyLimit::max(65536)),
            ),
        ]);
    }
    routes
}

pub(super) fn writes(domain: MediaDomain) -> Vec<(&'static str, &'static str)> {
    let mut out = vec![
        ("PUT", "/api/v3/config/host/{id}"),
        ("PUT", "/api/v3/config/importlist/{id}"),
        ("PUT", "/api/v3/config/downloadclient/{id}"),
        ("PUT", "/api/v3/config/mediamanagement/{id}"),
        ("PUT", "/api/v3/config/naming/{id}"),
        ("PUT", "/api/v3/config/indexer/{id}"),
        ("PUT", "/api/v3/config/ui/{id}"),
    ];
    if domain == MediaDomain::Movies {
        out.push(("PUT", "/api/v3/config/metadata/{id}"));
    }
    if domain == MediaDomain::Tv {
        out.extend([
            ("POST", "/api/v3/languageprofile"),
            ("PUT", "/api/v3/languageprofile/{id}"),
            ("DELETE", "/api/v3/languageprofile/{id}"),
        ]);
    }
    out
}

pub(super) fn no_arguments(RawQuery(query): RawQuery) -> Result<()> {
    if query.is_some_and(|s| !s.is_empty()) {
        return Err(Failure::new(StatusCode::BAD_REQUEST));
    }
    Ok(())
}

async fn ui_language_id(c: &libsql::Connection, domain: MediaDomain) -> Result<i32> {
    let code = crate::library::ui_language(c, domain)
        .await
        .map_err(|_| unavailable())?;
    crate::languages::iso_language_id(domain, code).ok_or_else(unavailable)
}

async fn language(app: &Application) -> Result<&'static str> {
    let c = app.db.connect().await?;
    crate::library::ui_language(&c, app.domain)
        .await
        .map_err(|_| unavailable())
}

async fn locale(State(app): State<Application>, query: RawQuery) -> Result {
    no_arguments(query)?;
    Ok(Json(json!({"identifier":language(&app).await?})))
}
async fn localization(
    State(app): State<Application>,
    path: Option<Path<String>>,
    query: RawQuery,
) -> Result {
    no_arguments(query)?;
    if let Some(Path(raw)) = path {
        parse_id(&raw)?;
    }
    let mut strings = json!({
        "Activity":"Activity","Add":"Add","Apply":"Apply","Backup":"Backup",
        "Calendar":"Calendar","Cancel":"Cancel","Close":"Close","Delete":"Delete",
        "DownloadClients":"Download clients","Edit":"Edit","Enabled":"Enabled",
        "General":"General","Health":"Health","History":"History","Indexers":"Indexers",
        "ImportLists":"Import lists","Language":"Language","Library":"Library",
        "MediaManagement":"Media management","Metadata":"Metadata","Movies":"Movies",
        "Name":"Name","Notifications":"Notifications","Profiles":"Profiles",
        "Quality":"Quality","Queue":"Queue","Refresh":"Refresh","RootFolders":"Root folders",
        "Save":"Save","Search":"Search","Series":"Series","Settings":"Settings",
        "System":"System","Tags":"Tags","Tasks":"Tasks","Title":"Title","Wanted":"Wanted"
    });
    if language(&app).await? == "is" {
        let labels: std::collections::BTreeMap<String, String> =
            serde_json::from_str(include_str!("../../frontend/src/lib/is.json"))
                .map_err(|_| unavailable())?;
        for label in strings
            .as_object_mut()
            .ok_or_else(unavailable)?
            .values_mut()
        {
            let english = label.as_str().ok_or_else(unavailable)?;
            *label = json!(labels.get(english).ok_or_else(unavailable)?);
        }
    }
    Ok(Json(json!({"id":0,"strings":strings})))
}

// The retired Sonarr facade accepts changes without allocating an entity,
// modifying matching policy or touching movie profile languages.
fn deprecated_profile() -> Value {
    let english = json!({"id":1,"name":"English"});
    json!({"id":1,"name":"Deprecated","upgradeAllowed":true,"cutoff":english,
        "languages":[{"id":0,"language":english,"allowed":true}]})
}
async fn profile_list(query: RawQuery) -> Result {
    no_arguments(query)?;
    Ok(Json(json!([deprecated_profile()])))
}
async fn profile(path: Option<Path<String>>, query: RawQuery) -> Result {
    no_arguments(query)?;
    if let Some(Path(raw)) = path {
        parse_id(&raw)?;
    }
    Ok(Json(deprecated_profile()))
}
fn invalid() -> Failure {
    Failure::new(StatusCode::BAD_REQUEST)
}

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct LegacyProfile {
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<i32>,
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    upgrade_allowed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cutoff: Option<LegacyLanguage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    languages: Option<Vec<LegacyItem>>,
}
#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct LegacyLanguage {
    id: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
}
#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct LegacyItem {
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<i32>,
    language: LegacyLanguage,
    allowed: bool,
}
async fn echo(
    path: Option<Path<String>>,
    query: RawQuery,
    body: std::result::Result<Json<LegacyProfile>, JsonRejection>,
) -> Result<(StatusCode, Json<LegacyProfile>)> {
    no_arguments(query)?;
    if let Some(Path(raw)) = path {
        parse_id(&raw)?;
    }
    let resource = body.map_err(Failure::json)?;
    Ok((StatusCode::ACCEPTED, resource))
}
async fn remove(Path(raw): Path<String>, query: RawQuery) -> Result<StatusCode> {
    no_arguments(query)?;
    parse_id(&raw)?;
    Ok(StatusCode::OK)
}

use axum::{Extension, extract::State};
#[derive(Clone, Copy)]
enum Section {
    Metadata,
    Naming,
    Host,
    Usability,
    Downloads,
    Media,
    Lists,
    Indexers,
}
fn unavailable() -> Failure {
    Failure::new(StatusCode::SERVICE_UNAVAILABLE)
}

async fn list_settings(c: &libsql::Connection, app: &Application) -> Result<(String, i32, bool)> {
    let row=c.query("SELECT level,coalesce(tag_id,0),EXISTS(SELECT 1 FROM list_cleanup_policies WHERE media_type=?1) FROM v3_import_list_settings WHERE media_type=?1",[app.media()]).await?.next().await?.ok_or_else(unavailable)?;
    Ok((row.get(0)?, wire_id(row.get(1)?)?, row.get::<i64>(2)? != 0))
}

// The GET projection is also the PUT allowlist for fields without a native setter.
// Host credentials and private filesystem paths must never come from the installation.
fn reference_fields(section: Section, app: &Application) -> serde_json::Map<String, Value> {
    let tv = app.is_tv();
    let fields = match section {
        Section::Host => {
            let mut fields = json!({
                "instanceName":"hrrdarr","urlBase":app.prefix(),"authenticationMethod":"external",
                "port":0,"sslPort":0,"enableSsl":false,"launchBrowser":false,
                "authenticationRequired":"enabled","analyticsEnabled":false,
                "logLevel":"info","logSizeLimit":1,
                "updateAutomatically":false,"updateMechanism":"external",
                "proxyEnabled":false,"proxyType":"http","proxyPort":0,"proxyBypassLocalAddresses":false,
                "certificateValidation":"enabled","trustCgnatIpAddresses":false
            });
            for key in [
                "bindAddress",
                "allowedHosts",
                "username",
                "password",
                "passwordConfirmation",
                "apiKey",
                "oidcAuthority",
                "oidcClientId",
                "oidcClientSecret",
                "oidcUserIdentifier",
                "oidcScopes",
                "consoleLogLevel",
                "branch",
                "sslCertPath",
                "sslKeyPath",
                "sslCertPassword",
                "trustedNetworks",
                "applicationUrl",
                "updateScriptPath",
                "proxyHostname",
                "proxyUsername",
                "proxyPassword",
                "proxyBypassFilter",
                "backupFolder",
            ] {
                fields[key] = json!("");
            }
            fields
        }
        Section::Usability => {
            let mut fields = json!({
                "firstDayOfWeek":0,"calendarWeekColumnHeader":"ddd M/D",
                "shortDateFormat":"MMM D YYYY","longDateFormat":"dddd, MMMM D YYYY",
                "timeFormat":"h(:mm)a","showRelativeDates":true,"theme":"auto"
            });
            if tv {
                fields["timeZone"] = json!("");
            } else {
                fields["movieRuntimeFormat"] = json!("hoursMinutes");
                fields["movieInfoLanguage"] = json!(1);
            }
            fields
        }
        Section::Downloads => {
            let mut fields = json!({
                "autoRedownloadFailed":true,"autoRedownloadFailedFromInteractiveSearch":true
            });
            if !tv {
                fields["checkForFinishedDownloadInterval"] = json!(1);
            }
            fields
        }
        Section::Media => {
            let mut fields = json!({
                "deleteEmptyFolders":false,"rescanAfterRefresh":"always",
                "useScriptImport":false,"scriptImportPath":"","enableMediaInfo":true
            });
            if tv {
                fields["createEmptySeriesFolders"] = json!(false);
                fields["episodeTitleRequired"] = json!("always");
                fields["skipFreeSpaceCheckWhenGrabbing"] = json!(false);
                fields["seasonPackUpgrade"] = json!("all");
                fields["seasonPackUpgradeThreshold"] = json!(100);
            } else {
                fields["createEmptyMovieFolders"] = json!(false);
                fields["autoRenameFolders"] = json!(false);
                fields["pathsDefaultStatic"] = json!(false);
            }
            fields
        }
        _ => return serde_json::Map::new(),
    };
    let Value::Object(fields) = fields else {
        unreachable!()
    };
    fields
}

fn host_view(app: &Application, revision: i64, interval: i64, retention: i64) -> Value {
    let mut host = Value::Object(reference_fields(Section::Host, app));
    host["id"] = json!(1);
    host["backupRevision"] = json!(revision);
    host["backupInterval"] = json!(interval);
    host["backupRetention"] = json!(retention);
    host
}

fn file_date_to_wire(tv: bool, stored: &str) -> &'static str {
    match (tv, stored) {
        (true, "local_air_date") => "localAirDate",
        (true, "utc_air_date") => "utcAirDate",
        (false, "cinemas") => "cinemas",
        (false, "release") => "release",
        _ => "none",
    }
}

fn unmonitor_key(tv: bool) -> &'static str {
    if tv {
        "autoUnmonitorPreviouslyDownloadedEpisodes"
    } else {
        "autoUnmonitorPreviouslyDownloadedMovies"
    }
}

async fn read_media_extras(
    tx: &libsql::Connection,
    media: &str,
) -> Result<(bool, String, String, String)> {
    let row = tx
        .query(
            "SELECT set_permissions_linux,chmod_folder,chown_group,file_date FROM import_policies WHERE media_type=?",
            [media],
        )
        .await?
        .next()
        .await?
        .ok_or_else(unavailable)?;
    Ok((
        row.get::<i64>(0)? != 0,
        row.get::<String>(1)?,
        row.get::<Option<String>>(2)?.unwrap_or_default(),
        row.get::<String>(3)?,
    ))
}

async fn settings(
    State(app): State<Application>,
    Extension(section): Extension<Section>,
    path: Option<Path<String>>,
    query: RawQuery,
) -> Result {
    no_arguments(query)?;
    // The historical singleton controllers always return resource 1.
    if let Some(Path(raw)) = path {
        parse_id(&raw)?;
    }
    let c = app.db.connect().await?;
    let tx = c.transaction().await?;
    let mut item = match section {
        Section::Naming => return Err(invalid()),
        Section::Host => {
            // Restrict the projection to host information already exposed by
            // system status and the non-path backup policy. Never echo secrets.
            let policy = crate::backup::read_settings(&tx)
                .await
                .map_err(|_| unavailable())?;
            host_view(
                &app,
                policy.revision,
                policy.interval_days,
                policy.retention_days,
            )
        }
        Section::Metadata => {
            let country = tx
                .query(
                    "SELECT country FROM movie_certification_settings WHERE id=1",
                    (),
                )
                .await?
                .next()
                .await?
                .ok_or_else(unavailable)?
                .get::<String>(0)?;
            json!({"id":1,"certificationCountry":country})
        }
        Section::Usability => {
            let mode = tx
                .query(
                    "SELECT color_impaired FROM ui_accessibility_settings WHERE media_type=?",
                    [app.media()],
                )
                .await?
                .next()
                .await?
                .ok_or_else(unavailable)?
                .get::<i64>(0)?;
            json!({"id":1,"uiLanguage":ui_language_id(&tx, app.domain).await?,"enableColorImpairedMode":mode==1})
        }
        Section::Lists => {
            // Per-list consent has no global representation. While a grant
            // exists, suspend global reporting and omit its level.
            let (level, tag, active) = list_settings(&tx, &app).await?;
            let mut result = json!({"id":1});
            if !active {
                result["listSyncLevel"] = json!(level);
            }
            if app.is_tv() {
                result["listSyncTag"] = json!(tag);
            }
            result
        }
        Section::Downloads => {
            let policy = crate::import_policy::read(&tx, app.domain)
                .await
                .map_err(|_| unavailable())?;
            let completed = crate::completed_download_handling::read(&tx, app.domain)
                .await
                .map_err(|_| unavailable())?;
            json!({"id":1,"enableCompletedDownloadHandling":completed.enabled,
                "downloadClientWorkingFolders":policy.download_client_working_folders})
        }
        Section::Media => {
            use crate::revision_policy::{self, Mode};
            let policy = crate::import_policy::read(&tx, app.domain)
                .await
                .map_err(|_| unavailable())?;
            let (set_permissions_linux, chmod_folder, chown_group, file_date) =
                read_media_extras(&tx, app.media()).await?;
            let revision = revision_policy::read(&tx, app.domain)
                .await
                .map_err(|_| unavailable())?;
            let recycle = crate::recycle_bin::read(&tx, app.domain)
                .await
                .map_err(|_| unavailable())?;
            let proper = match revision.mode {
                Mode::PreferAndUpgrade => "preferAndUpgrade",
                Mode::DoNotUpgrade => "doNotUpgrade",
                Mode::DoNotPrefer => "doNotPrefer",
            };
            let mut item = json!({"id":1,"downloadPropersAndRepacks":proper,"recycleBin":recycle.path,
                "recycleBinCleanupDays":recycle.cleanup_days,"skipFreeSpaceCheckWhenImporting":policy.skip_free_space_check_when_importing,
                "copyUsingHardlinks":policy.use_hardlinks,
                (unmonitor_key(app.is_tv())):policy.unmonitor_deleted_files,
                "importExtraFiles":policy.import_extra_files,"extraFileExtensions":policy.extra_file_extensions,
                "minimumFreeSpaceWhenImporting":wire_id(policy.minimum_free_space_mib)?,
                "setPermissionsLinux":set_permissions_linux,
                "chmodFolder":chmod_folder,
                "chownGroup":chown_group,
                "fileDate":file_date_to_wire(app.is_tv(), &file_date)});
            if app.is_tv() {
                let row = tx
                    .query("SELECT extensions FROM tv_rejected_extensions", ())
                    .await?
                    .next()
                    .await?
                    .ok_or_else(unavailable)?;
                item["userRejectedExtensions"] = json!(row.get::<String>(0)?);
            }
            item
        }
        Section::Indexers => {
            let opts = crate::providers::indexer_options::read(&tx, app.domain)
                .await
                .map_err(|_| unavailable())?;
            let mut item = json!({"id":1, "minimumAge":opts.minimum_age_minutes,"retention":opts.retention_days,"maximumSize":opts.maximum_size_mib});
            if !app.is_tv() {
                item["preferIndexerFlags"] = json!(opts.prefer_indexer_flags);
                item["allowHardcodedSubs"] = json!(opts.allow_hardcoded_subs);
                item["whitelistedHardcodedSubs"] = json!(opts.whitelisted_hardcoded_subs);
                let delay = crate::delay_profiles::catalog(&tx, app.domain)
                    .await
                    .map_err(|_| unavailable())?;
                item["availabilityDelay"] = json!(delay.availability_delay_days.unwrap_or(0));
            }
            if let Some(minutes) = rss_minutes(&tx, &app).await? {
                item["rssSyncInterval"] = json!(minutes);
            }
            item
        }
    };
    tx.commit().await?;
    if matches!(
        section,
        Section::Downloads | Section::Media | Section::Usability
    ) {
        item.as_object_mut()
            .ok_or_else(unavailable)?
            .extend(reference_fields(section, &app));
    }
    Ok(Json(item))
}

/// How often feeds are read, in minutes, or 0 when RSS sync is off. Per-indexer schedules can only be
/// summarized by one V3 value when they all use the same whole-minute cadence.
///
/// Schedules that an edit switched off count until the worker renews them. Before the first schedule
/// it is what new ones will get. Otherwise a client that saves what it read would turn RSS off.
async fn rss_minutes(c: &libsql::Connection, app: &Application) -> Result<Option<i64>> {
    let row = c
        .query(
            "SELECT min(interval_seconds) FILTER (WHERE enabled=1),max(interval_seconds) FILTER (WHERE enabled=1),
                min(interval_seconds) FILTER (WHERE error_code='provider_changed'),max(interval_seconds) FILTER (WHERE error_code='provider_changed'),
                count(*),(SELECT interval_seconds FROM rss_sync_defaults WHERE media_type=?1)
             FROM rss_schedules WHERE media_type=?1",
            [app.media()],
        )
        .await?
        .next()
        .await?
        .ok_or_else(unavailable)?;
    let (min, max) = match (row.get::<Option<i64>>(0)?, row.get::<Option<i64>>(2)?) {
        (Some(min), _) => (min, row.get(1)?),
        (None, Some(min)) => (min, row.get(3)?),
        (None, None) if row.get::<i64>(4)? > 0 => (0, 0),
        (None, None) => {
            let next = row
                .get::<Option<i64>>(5)?
                .unwrap_or_else(|| crate::commands::rss::default_interval_seconds(app.domain));
            (next, next)
        }
    };
    Ok((min == max && min % 60 == 0).then_some(min / 60))
}
