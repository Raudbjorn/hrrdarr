use super::*;

fn valid_station_directory(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 1024
        && path
            .strip_prefix('/')
            .unwrap_or(path)
            .split('/')
            .all(|part| part.trim() == part && label_client::downloadstation::safe_segment(part))
}

fn validate_flood_tags(
    tv: Option<&TorrentLabelScope>,
    movies: Option<&TorrentLabelScope>,
    is_flood: bool,
) -> Result<()> {
    let domain_labels: BTreeSet<String> = tv
        .into_iter()
        .chain(movies)
        .flat_map(|s| {
            std::iter::once(s.category.to_lowercase())
                .chain(s.imported_category.iter().map(|c| c.to_lowercase()))
        })
        .collect();
    for s in tv.into_iter().chain(movies) {
        if !is_flood
            && (!s.extra_tags.is_empty()
                || !s.extra_imported_tags.is_empty()
                || !s.additional_tags.is_empty())
        {
            return Err(bad());
        }
        if s.extra_tags.len() > 16
            || s.extra_imported_tags.len() > 16
            || s.additional_tags.len() > 7
            || (!s.extra_imported_tags.is_empty() && s.imported_category.is_none())
        {
            return Err(bad());
        }
        let mut extra = BTreeSet::new();
        for tag in &s.extra_tags {
            let key = tag.to_lowercase();
            if !valid_torrent_label(tag) || domain_labels.contains(&key) || !extra.insert(key) {
                return Err(bad());
            }
        }
        let mut imported_extra = BTreeSet::new();
        for tag in &s.extra_imported_tags {
            let key = tag.to_lowercase();
            if !valid_torrent_label(tag)
                || domain_labels.contains(&key)
                || extra.contains(&key)
                || !imported_extra.insert(key)
            {
                return Err(bad());
            }
        }
        let mut additional = BTreeSet::new();
        for &code in &s.additional_tags {
            if code > 6 || !additional.insert(code) {
                return Err(bad());
            }
        }
    }
    Ok(())
}

pub(super) fn validate_labels(
    settings: &ProviderSettings,
    tv: Option<&TorrentLabelScope>,
    movies: Option<&TorrentLabelScope>,
) -> Result<()> {
    use ProviderSettings::*;
    validate_flood_tags(tv, movies, matches!(settings, Flood { .. }))?;
    let mut labels = BTreeSet::new();
    let mut roots = Vec::<String>::new();
    for s in tv.into_iter().chain(movies) {
        if !matches!(settings, Rtorrent { .. })
            && [s.recent_priority, s.older_priority]
                .iter()
                .any(|p| matches!(p, TorrentQueuePriority::VeryLow | TorrentQueuePriority::Low))
        {
            return Err(bad());
        }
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
                Deluge { .. } | Flood { .. } | Aria2 { .. } => !valid_remote_directory(path),
                Rtorrent { .. } => !label_client::rtorrent::valid_directory(path),
                Downloadstation { .. } => !valid_station_directory(path),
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
        if !matches!(settings, Downloadstation { .. }) {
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
    }
    if matches!(settings, Downloadstation { .. })
        && let (Some(a), Some(b)) = (
            tv.and_then(|s| s.directory.as_deref()),
            movies.and_then(|s| s.directory.as_deref()),
        )
        && usenet_downloadstation::overlap(a, b)
    {
        return Err(bad());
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
        if [s.recent_priority, s.older_priority]
            .iter()
            .any(|p| matches!(p, TorrentQueuePriority::VeryLow | TorrentQueuePriority::Low))
        {
            return Err(bad());
        }
        if let TorrentPlacement::Category { category } = &s.placement
            && !names.insert(category.to_lowercase())
        {
            return Err(bad());
        }
        if let Some(name) = &s.imported_category
            && (!matches!(
                settings,
                ProviderSettings::Transmission { .. } | ProviderSettings::Vuze { .. }
            ) || !matches!(s.placement, TorrentPlacement::Category { .. })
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
        let media = if tv_domain { "tv" } else { "movies" };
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
            Transmission { tv, movies, .. } | Vuze { tv, movies, .. } => {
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
        if !(imported.is_none()
            && directory.is_none()
            && completed.is_none()
            && ratio.is_none()
            && state.is_none()
            && !inactive
            && !upload
            && station_directory.is_none())
        {
            conn.execute("INSERT INTO download_scope_options(provider_id,media_type,implementation,imported_category,directory,completed_directory,seed_ratio_percent,utorrent_initial_state,use_inactive_seeding_time,upload_nzb,station_directory) VALUES(?,?,?,?,?,?,?,?,?,?,?)",
                params![id, media, settings.implementation(),imported,directory,completed,ratio.map(i64::from),state,i64::from(inactive),i64::from(upload),station_directory]).await?;
        }
        if matches!(settings, Flood { .. })
            && let Some(scope) = label
            && (!scope.extra_tags.is_empty()
                || !scope.extra_imported_tags.is_empty()
                || !scope.additional_tags.is_empty())
        {
            let extra = serde_json::to_string(&scope.extra_tags).map_err(|_| bad())?;
            let extra_imported =
                serde_json::to_string(&scope.extra_imported_tags).map_err(|_| bad())?;
            let additional = serde_json::to_string(&scope.additional_tags).map_err(|_| bad())?;
            conn.execute(
                "INSERT INTO flood_scope_tags(provider_id,media_type,extra_tags,extra_imported_tags,additional_tags) VALUES(?,?,?,?,?)",
                params![id, media, extra, extra_imported, additional],
            )
            .await?;
        }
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

fn slug(title: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for ch in title.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            dash = false;
        } else if !dash && !out.is_empty() {
            out.push('-');
            dash = true;
        }
    }
    out.trim_end_matches('-').to_owned()
}

fn clean_flood_tag(raw: &str) -> Option<String> {
    let mut cleaned = String::new();
    for ch in raw.trim().chars().filter(|c| !c.is_control() && *c != ',') {
        if cleaned.len() + ch.len_utf8() > 256 {
            break;
        }
        cleaned.push(ch);
    }
    let trimmed = cleaned.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

pub(super) async fn flood_additional_tags(
    db: &Database,
    target: &crate::db::MediaTarget,
    selected: &[u8],
    meta: Option<&qbittorrent::FloodReleaseMetadata>,
) -> Result<Vec<String>> {
    if selected.is_empty() {
        return Ok(Vec::new());
    }
    let c = db.connect().await?;
    let (primary, db_year, affiliation): (Option<String>, Option<i64>, Option<String>) =
        match target {
            crate::db::MediaTarget::Episode(id) => {
                if let Some(row) = c
                    .query(
                        "SELECT s.title, s.year, s.network FROM episodes e JOIN series s ON s.id=e.series_id WHERE e.id=?",
                        [*id],
                    )
                    .await?
                    .next()
                    .await?
                {
                    let title: String = row.get(0)?;
                    (Some(slug(&title)), row.get(1)?, row.get(2)?)
                } else {
                    (None, None, None)
                }
            }
            crate::db::MediaTarget::Movie(id) => {
                if let Some(row) = c
                    .query(
                        "SELECT (SELECT mc.title FROM movie_collection_members mem JOIN movie_collections mc ON mc.id=mem.collection_id WHERE mem.metadata_id=m.metadata_id ORDER BY mc.id LIMIT 1), md.year, md.studio FROM movies m JOIN movie_metadata md ON md.id=m.metadata_id WHERE m.id=?",
                        [*id],
                    )
                    .await?
                    .next()
                    .await?
                {
                    (row.get(0)?, row.get(1)?, row.get(2)?)
                } else {
                    (None, None, None)
                }
            }
        };
    let indexer_name = if selected.contains(&5)
        && let Some(meta) = meta
        && !meta.indexer_id.is_nil()
    {
        c.query(
            "SELECT name FROM providers WHERE id=?",
            [meta.indexer_id.to_string()],
        )
        .await?
        .next()
        .await?
        .map(|row| row.get::<String>(0))
        .transpose()?
    } else {
        None
    };
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    let mut push = |raw: &str| {
        if let Some(tag) = clean_flood_tag(raw)
            && seen.insert(tag.to_lowercase())
        {
            out.push(tag);
        }
    };
    for &code in selected {
        match code {
            0 => {
                if let Some(value) = &primary {
                    push(value);
                }
            }
            1 => {
                if let Some(quality) = meta.and_then(|m| m.quality.as_deref()) {
                    push(quality);
                }
            }
            2 => {
                if let Some(meta) = meta {
                    for language in &meta.languages {
                        push(language);
                    }
                }
            }
            3 => {
                if let Some(group) = meta.and_then(|m| m.release_group.as_deref()) {
                    push(group);
                }
            }
            4 => {
                if let Some(year) = db_year.or_else(|| meta.and_then(|m| m.year)) {
                    push(&year.to_string());
                }
            }
            5 => {
                if let Some(name) = &indexer_name {
                    push(name);
                }
            }
            6 => {
                if let Some(value) = &affiliation {
                    push(value);
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::clean_flood_tag;

    #[test]
    fn clean_flood_tag_bounds_utf8_bytes() {
        let wide = "\u{3042}".repeat(100);
        let cleaned = clean_flood_tag(&wide).expect("non-empty tag");
        assert!(cleaned.len() <= 256, "len={} bytes", cleaned.len());
        assert_eq!(cleaned.len(), 255);
        assert_eq!(cleaned.chars().count(), 85);
        assert_eq!(clean_flood_tag(" ,a\nb,c ").as_deref(), Some("abc"));
        assert!(clean_flood_tag(" , \t\n ").is_none());
    }
}
