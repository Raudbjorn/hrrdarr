use super::*;

pub(super) fn validate_labels(
    settings: &ProviderSettings,
    tv: Option<&TorrentLabelScope>,
    movies: Option<&TorrentLabelScope>,
) -> Result<()> {
    use ProviderSettings::*;
    let mut labels = BTreeSet::new();
    let mut roots = Vec::<String>::new();
    for s in tv.into_iter().chain(movies) {
        if !labels.insert(&s.category)
            || matches!(settings, Utorrent { .. })
                && std::iter::once(&s.category)
                    .chain(&s.imported_category)
                    .any(|c| matches!(c.as_str(), "." | ".."))
            || s.imported_category.as_ref().is_some_and(|c| {
                !matches!(
                    settings,
                    Deluge { .. } | Rtorrent { .. } | Utorrent { .. } | Flood { .. }
                ) || !valid_torrent_label(c)
                    || !labels.insert(c)
            })
            || s.directory.as_ref().is_some_and(|path| match settings {
                Deluge { .. } => !valid_remote_directory(path),
                Rtorrent { .. } => !label_client::rtorrent::valid_directory(path),
                _ => true,
            })
            || s.completed_directory.as_ref().is_some_and(|path| {
                !(matches!(settings, Deluge { .. })
                    || matches!(settings, Utorrent { .. }) && s.imported_category.is_some())
                    || !valid_remote_directory(path)
            })
            || s.seed_ratio_percent
                .is_some_and(|n| !matches!(settings, Deluge { .. }) || !(1..=100_000).contains(&n))
            || s.utorrent_initial_state.as_deref().is_some_and(|v| {
                !matches!(settings, Utorrent { .. })
                    || !matches!((v, s.add_paused), ("forced", false) | ("paused", true))
            })
        {
            return Err(bad());
        }
        for path in s.directory.iter().chain(&s.completed_directory) {
            let root = path.replace('\\', "/").to_lowercase();
            if roots.iter().any(|other| {
                transmission::within(other, &root) || transmission::within(&root, other)
            }) {
                return Err(bad());
            }
            roots.push(root);
        }
    }
    Ok(())
}

pub(super) fn validate_transmission(
    settings: &ProviderSettings,
    tv: Option<&TransmissionScope>,
    movies: Option<&TransmissionScope>,
) -> Result<()> {
    let mut names = BTreeSet::new();
    for s in tv.into_iter().chain(movies) {
        if let TorrentPlacement::Category { category } = &s.placement
            && !names.insert(category.to_lowercase())
        {
            return Err(bad());
        }
        if let Some(name) = &s.imported_category
            && (!matches!(settings, ProviderSettings::Transmission { .. })
                || !matches!(s.placement, TorrentPlacement::Category { .. })
                || !valid_torrent_category(name)
                || !names.insert(name.to_lowercase()))
        {
            return Err(bad());
        }
    }
    Ok(())
}

pub(super) async fn store(conn: &Connection, id: &str, settings: &ProviderSettings) -> Result<()> {
    use ProviderSettings::*;
    for domain in settings.client_domains() {
        let tv_domain = domain == MediaDomain::Tv;
        let label = settings.label_scope(domain);
        let mut imported = label.and_then(|s| s.imported_category.as_deref());
        let mut inactive = false;
        let mut upload = false;
        let mut station_directory = None;
        match settings {
            Qbittorrent { tv, movies, .. } => {
                inactive = (if tv_domain { tv } else { movies })
                    .as_ref()
                    .is_some_and(|s| s.use_inactive_seeding_time)
            }
            Transmission { tv, movies, .. } => {
                imported = (if tv_domain { tv } else { movies })
                    .as_ref()
                    .and_then(|s| s.imported_category.as_deref())
            }
            UsenetDownloadStation { tv, movies, .. } => {
                station_directory = (if tv_domain { tv } else { movies })
                    .as_ref()
                    .and_then(|s| s.directory.as_deref());
            }
            Sabnzbd { tv, movies, .. } => {
                upload = (if tv_domain { tv } else { movies })
                    .as_ref()
                    .is_some_and(|s| s.upload_nzb)
            }
            Nzbget { tv, movies, .. } => {
                upload = (if tv_domain { tv } else { movies })
                    .as_ref()
                    .is_some_and(|s| s.upload_nzb)
            }
            _ => {}
        }
        let directory = label.and_then(|s| s.directory.as_deref());
        let completed = label.and_then(|s| s.completed_directory.as_deref());
        let ratio = label.and_then(|s| s.seed_ratio_percent);
        let state = label.and_then(|s| s.utorrent_initial_state.as_deref());
        if imported.is_none()
            && directory.is_none()
            && completed.is_none()
            && ratio.is_none()
            && state.is_none()
            && !inactive
            && !upload
            && station_directory.is_none()
        {
            continue;
        }
        conn.execute("INSERT INTO download_scope_options(provider_id,media_type,implementation,imported_category,directory,completed_directory,seed_ratio_percent,utorrent_initial_state,use_inactive_seeding_time,upload_nzb,station_directory) VALUES(?,?,?,?,?,?,?,?,?,?,?)",
            params![id, if tv_domain { "tv" } else { "movies" }, settings.implementation(),imported,directory,completed,ratio.map(i64::from),state,i64::from(inactive),i64::from(upload),station_directory]).await?;
    }
    Ok(())
}

pub(super) async fn series_tags(db: &Database, episode: i64) -> Result<Vec<String>> {
    let c = db.connect().await?;
    let mut rows = c.query("SELECT t.label FROM episodes e JOIN series_tags s ON s.series_id=e.series_id JOIN tags t ON t.id=s.tag_id AND t.media_type='tv' WHERE e.id=? ORDER BY t.label LIMIT 65",[episode]).await?;
    let mut names = Vec::new();
    while let Some(row) = rows.next().await? {
        names.push(row.get(0)?);
    }
    Ok(names)
}
