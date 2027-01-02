use super::*;

pub(super) async fn round_trip(
    client: &reqwest::Client,
    route: &str,
    section: &str,
    tv: bool,
    item: &Value,
) {
    let (common, specific, ignored, replacement) = match section {
        "host" => (
            "bindAddress port sslPort enableSsl launchBrowser authenticationMethod authenticationRequired allowedHosts analyticsEnabled username password passwordConfirmation oidcAuthority oidcClientId oidcClientSecret oidcUserIdentifier oidcScopes logLevel logSizeLimit consoleLogLevel branch apiKey sslCertPath sslKeyPath sslCertPassword urlBase trustedNetworks instanceName applicationUrl updateAutomatically updateMechanism updateScriptPath proxyEnabled proxyType proxyHostname proxyPort proxyUsername proxyPassword proxyBypassFilter proxyBypassLocalAddresses certificateValidation backupFolder backupInterval backupRetention trustCgnatIpAddresses",
            "",
            "password",
            json!("not-stored"),
        ),
        "ui" => (
            "firstDayOfWeek calendarWeekColumnHeader shortDateFormat longDateFormat timeFormat showRelativeDates enableColorImpairedMode theme uiLanguage",
            if tv {
                "timeZone"
            } else {
                "movieRuntimeFormat movieInfoLanguage"
            },
            "theme",
            json!("dark"),
        ),
        "downloadclient" => (
            "downloadClientWorkingFolders enableCompletedDownloadHandling autoRedownloadFailed autoRedownloadFailedFromInteractiveSearch",
            if tv {
                ""
            } else {
                "checkForFinishedDownloadInterval"
            },
            "autoRedownloadFailed",
            json!(false),
        ),
        "mediamanagement" => (
            "recycleBin recycleBinCleanupDays downloadPropersAndRepacks deleteEmptyFolders fileDate rescanAfterRefresh setPermissionsLinux chmodFolder chownGroup skipFreeSpaceCheckWhenImporting minimumFreeSpaceWhenImporting copyUsingHardlinks useScriptImport scriptImportPath importExtraFiles extraFileExtensions enableMediaInfo",
            if tv {
                "autoUnmonitorPreviouslyDownloadedEpisodes createEmptySeriesFolders episodeTitleRequired skipFreeSpaceCheckWhenGrabbing userRejectedExtensions seasonPackUpgrade seasonPackUpgradeThreshold"
            } else {
                "autoUnmonitorPreviouslyDownloadedMovies createEmptyMovieFolders autoRenameFolders pathsDefaultStatic"
            },
            "deleteEmptyFolders",
            json!(true),
        ),
        _ => return,
    };
    for key in common.split_whitespace().chain(specific.split_whitespace()) {
        assert!(item.get(key).is_some(), "missing {route}: {key}");
    }
    // Host requires an installed operator; its full PUT runs in backups.rs.
    if section == "host" {
        return;
    }
    let url = format!("{route}/1");
    if section == "ui" {
        for _ in 0..2 {
            let saved = write(client.put(&url), json!({"theme":"dark"}), 202).await;
            assert_eq!(saved["theme"], "dark");
        }
        write(client.put(&url), item.clone(), 202).await;
    }
    let mut body = item.clone();
    body[ignored] = replacement;
    // Media policy fields are persisted, so a fresh GET must reflect edits and sparse updates.
    if section == "mediamanagement" {
        body["rescanAfterRefresh"] = json!("afterManual");
        body[if tv {
            "createEmptySeriesFolders"
        } else {
            "createEmptyMovieFolders"
        }] = json!(true);
        assert_eq!(write(client.put(&url), body.clone(), 202).await, body);
        assert_eq!(response(client, route, 200).await, body);
        write(
            client.put(&url),
            json!({"rescanAfterRefresh":"invalid"}),
            400,
        )
        .await;
        assert_eq!(response(client, route, 200).await, body);
        assert_eq!(write(client.put(&url), item.clone(), 202).await, *item);
    } else {
        // These fields now drive native preferences and retry policy in this domain.
        assert_eq!(write(client.put(&url), body.clone(), 202).await, body);
        assert_eq!(response(client, route, 200).await, body);
        assert_eq!(write(client.put(&url), item.clone(), 202).await, *item);
    }
    body["unknownSetting"] = json!(false);
    write(client.put(&url), body, 400).await;
    assert_eq!(response(client, route, 200).await, *item);
}
