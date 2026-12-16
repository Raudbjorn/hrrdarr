//! Application subscriptions share the native calendar's read transaction,
//! UTC clock, monitoring rules, output bounds and escaping. Subscription filters
//! and UIDs follow the mounted client instead of the native JSON interface.
use super::*;

struct Subscription {
    selection: Selector,
    window: Window,
    all_day: bool,
    tags: Option<String>,
}

fn options(media: MediaDomain, raw: &str, now: i64) -> Result<Subscription> {
    let bad = || invalid("Invalid calendar subscription filter");
    if raw.len() > MAX_QUERY_BYTES {
        return Err(bad());
    }
    let mut seen = BTreeSet::new();
    let mut selection = selector(media);
    let (mut past, mut future) = (DEFAULT_PAST_DAYS, DEFAULT_FUTURE_DAYS);
    let mut all_day = false;
    let mut tags = None;
    let mut releases = BTreeSet::new();
    for (name, value) in url::form_urlencoded::parse(raw.as_bytes()) {
        let key = name.to_ascii_lowercase();
        if key != "releasetypes" && !seen.insert(key.clone()) {
            return Err(bad());
        }
        let days = || {
            digits(&value, 3)
                .filter(|n| *n < MAX_WINDOW_DAYS)
                .ok_or_else(bad)
        };
        match key.as_str() {
            "pastdays" => past = days()?,
            "futuredays" => future = days()?,
            "unmonitored" => selection.include_unmonitored = flag(&value.to_ascii_lowercase())?,
            "tags" => tags = Some(value.into_owned()),
            "premieresonly" if media == MediaDomain::Tv => {
                selection.premieres_only = flag(&value.to_ascii_lowercase())?;
            }
            // The Radarr link generator also sends this flag. Its release
            // events are always dates, even when the flag is false.
            "asallday" => all_day = flag(&value.to_ascii_lowercase())?,
            "releasetypes" if media == MediaDomain::Movies => {
                for part in value.split(',') {
                    releases.insert(match part.to_ascii_lowercase().as_str() {
                        "cinemarelease" | "0" => MovieReleaseType::InCinemas,
                        "digitalrelease" | "1" => MovieReleaseType::Digital,
                        "physicalrelease" | "2" => MovieReleaseType::Physical,
                        _ => return Err(bad()),
                    });
                }
            }
            _ => return Err(bad()),
        }
    }
    if !releases.is_empty() {
        selection.release_types = releases;
    }
    Ok(Subscription {
        selection,
        window: feed_window(past, future, now)?,
        all_day,
        tags,
    })
}

async fn resolve_tags(c: &Connection, selection: &mut Selector, raw: &str) -> Result<()> {
    let catalog = crate::tags::catalog(c, selection.media)
        .await
        .map_err(|_| unavailable())?;
    for name in raw.split(',') {
        let tag = if name.bytes().all(|b| b.is_ascii_digit()) {
            let id = digits(name, 16).ok_or_else(|| invalid("Invalid tag ID"))?;
            catalog.iter().find(|tag| tag.id == id)
        } else {
            catalog
                .iter()
                .find(|tag| tag.label.eq_ignore_ascii_case(name))
        };
        let tag = tag.ok_or_else(|| invalid("Unknown calendar tag"))?;
        if !selection.tags.insert(tag.id) || selection.tags.len() > MAX_TAGS {
            return Err(invalid("Expected at most 64 distinct tags"));
        }
    }
    Ok(())
}

async fn episodes(
    c: &Connection,
    options: &Subscription,
    end: DateTime<Utc>,
) -> Result<Vec<ical::Event>> {
    // Bound the SQL candidates before the row cap. The native selector uses
    // whole seconds and an exclusive end, so retain the final second here.
    let window = Window {
        end: end + chrono::TimeDelta::seconds(1),
        ..options.window
    };
    let mut selected = select_tv(c, &options.selection, &window, MAX_FEED_ENTRIES).await?;
    if selected.diagnostics.invalid_dates != 0 {
        return Err(feed_incomplete());
    }
    // The native window includes all of its final UTC date. Subscriptions
    // stop at the opening midnight of that date, inclusive.
    selected
        .items
        .retain(|e| stored_instant(&e.starts_at).is_some_and(|start| start <= end));
    let mut events = tv_events(&selected.items)?;
    for (event, episode) in events.iter_mut().zip(&selected.items) {
        event.uid = format!("NzbDrone_episode_{}", id_of(&episode.target));
        if options.all_day
            && let ical::When::Timed { start, .. } = event.when
        {
            event.when = ical::When::AllDay(start.date_naive());
        }
    }
    Ok(events)
}

// Radarr selects a movie when *any* of its releases falls inside the window.
// The requested release types then select which events to publish for that
// movie. Filtering the dates individually would drop subsequent releases.
async fn movies(
    c: &Connection,
    options: &Subscription,
    end: DateTime<Utc>,
) -> Result<Vec<ical::Event>> {
    let mut predicates = Vec::new();
    for kind in MovieReleaseType::ALL {
        let column = format!("d.{}", kind.column());
        let epoch = floor_unixepoch_sql(&column);
        let valid = valid_sql(&column);
        predicates.push(format!(
            "({column} IS NOT NULL AND ({valid} IS NOT TRUE OR {epoch} BETWEEN ?1 AND ?2))"
        ));
    }
    let sql = format!(
        "SELECT d.id,d.title,d.status,d.studio,d.in_cinemas,d.digital_release,d.physical_release
         FROM movies m JOIN movie_metadata d ON d.id=m.metadata_id
         WHERE {} AND ({}) ORDER BY d.id LIMIT ?3",
        filter_sql(&options.selection),
        predicates.join(" OR ")
    );
    let start = options.window.start;
    let mut rows = c
        .query(
            &sql,
            libsql::params![
                start.timestamp(),
                end.timestamp(),
                MAX_FEED_ENTRIES as i64 + 1
            ],
        )
        .await?;
    let mut events = Vec::new();
    let mut count = 0;
    while let Some(row) = rows.next().await? {
        count += 1;
        if count > MAX_FEED_ENTRIES {
            return Err(resource_limit());
        }
        let mut dates = Vec::new();
        for kind in MovieReleaseType::ALL {
            if let Some(raw) = row.get::<Option<String>>(4 + kind.order() as i32)? {
                dates.push((kind, stored_instant(&raw).ok_or_else(feed_incomplete)?));
            }
        }
        if !dates.iter().any(|(_, date)| (start..=end).contains(date)) {
            continue;
        }
        let metadata_id: i64 = row.get(0)?;
        let title: String = row.get(1)?;
        let status = if row.get::<Option<String>>(2)?.as_deref() == Some("announced") {
            ical::Status::Tentative
        } else {
            ical::Status::Confirmed
        };
        for (kind, date) in dates {
            if !options.selection.release_types.contains(&kind) {
                continue;
            }
            if events.len() == MAX_FEED_ENTRIES {
                return Err(resource_limit());
            }
            let (suffix, label) = match kind {
                MovieReleaseType::InCinemas => ("cinemas", "Theatrical Release"),
                MovieReleaseType::Digital => ("digital", "Digital Release"),
                MovieReleaseType::Physical => ("physical", "Physical Release"),
            };
            events.push(ical::Event {
                uid: format!("Radarr_movie_{metadata_id}_{suffix}"),
                when: ical::When::AllDay(date.date_naive()),
                summary: format!("{title} ({label})"),
                description: None,
                category: row.get(3)?,
                status,
            });
        }
    }
    Ok(events)
}

async fn subscription(db: &Database, media: MediaDomain, raw: &str) -> Result<Response> {
    let now = clock()?;
    let mut options = options(media, raw, now)?;
    let end = options.window.end - chrono::Days::new(1);
    let (name, events) = read_only(db, async |c: &Connection| {
        if let Some(raw) = options.tags.as_deref().filter(|s| !s.is_empty()) {
            resolve_tags(c, &mut options.selection, raw).await?;
        }
        match media {
            MediaDomain::Tv => Ok(("Sonarr", episodes(c, &options, end).await?)),
            MediaDomain::Movies => Ok(("Radarr", movies(c, &options, end).await?)),
        }
    })
    .await?;
    render_feed(name, now, &events)
}

pub(crate) async fn client_feed(
    db: &Database,
    media: MediaDomain,
    raw: Option<&str>,
) -> std::result::Result<Response, StatusCode> {
    subscription(db, media, raw.unwrap_or_default())
        .await
        .map_err(|e| e.0)
}
