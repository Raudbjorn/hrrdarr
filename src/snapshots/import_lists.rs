//! Reconstruct disabled, credential-free lists. Membership is a cache, not a sync or an add.
use super::*;
use crate::{
    api::MediaDomain,
    import_lists::{
        catalog,
        model::{ImportListInput, ListItem, MAX_ITEMS, MAX_LISTS, Monitor, SettingValue},
        providers as native, store,
    },
    library::{Availability, NewItems, SeriesType, normalized_path},
};
use profiles::issue;
use uuid::{Builder, Variant, Version};

const LISTS: &str = "ImportLists";
const INVALID: ImportError = ImportError("invalid snapshot import list");

pub(super) struct Pending {
    input: ImportListInput,
    root: Option<String>,
    items: Vec<ListItem>,
}

fn settings(
    row: &Record,
    unsupported: &mut Vec<Unsupported>,
) -> Option<(&'static str, BTreeMap<String, SettingValue>)> {
    let implementation = match text(row, "Implementation").ok()? {
        "CustomImport" => "custom",
        "RadarrListImport" => "radarr_custom",
        "RSSImport" => "rss",
        "IMDbListImport" => "imdb_hosted",
        "StevenLuImport" => "stevenlu",
        "StevenLu2Import" => "stevenlu_hosted",
        "AniListImport" => "anilist",
        _ => return None,
    };
    let fields = (catalog::find(implementation)?.fields)();
    let raw: serde_json::Map<String, serde_json::Value> =
        serde_json::from_str(text(row, "Settings").ok()?).ok()?;
    if raw.len() > 128 {
        return None;
    }
    let mut mapped = BTreeMap::new();
    if implementation == "anilist" {
        mapped.insert("status".into(), SettingValue::Text("multiple".into()));
    }
    for (key, value) in raw {
        let name = match (implementation, key.to_ascii_lowercase().as_str()) {
            ("custom", "baseurl") | ("rss", "link") => "url",
            ("anilist", "importfinished") => "airing_finished",
            ("anilist", "importreleasing") => "airing_releasing",
            ("anilist", "importunreleased") => "airing_not_yet_released",
            ("anilist", "importcancelled") => "airing_cancelled",
            ("anilist", "importhiatus") => "airing_hiatus",
            _ => &key,
        };
        let field = fields.iter().find(|f| {
            !f.secret
                && (f.name.eq_ignore_ascii_case(name)
                    || f.name.replace('_', "").eq_ignore_ascii_case(name))
        });
        if let Some(field) = field
            && let Ok(value) = serde_json::from_value::<SettingValue>(value)
        {
            // Native URL settings are public; query parameters can contain feed tokens.
            if matches!(field.name, "url" | "link")
                && let SettingValue::Text(url) = &value
                && url.contains('?')
            {
                issue(
                    unsupported,
                    LISTS,
                    "Settings (private URL; list not reconstructed)",
                );
                return None;
            }
            if mapped.insert(field.name.to_owned(), value).is_some() {
                return None;
            }
        } else {
            // Only bounded field identifiers, never arbitrary JSON or credential values.
            if key.len() <= 64 && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                issue(unsupported, LISTS, &format!("Settings.{key}"));
            } else {
                issue(unsupported, LISTS, "Settings (unrecognized field)");
            }
        }
    }
    Some((implementation, mapped))
}

fn flag(row: &Record, name: &str, default: bool) -> Result<bool> {
    if !row.contains_key(name) {
        return Ok(default);
    }
    Ok(boolean(row, name)? == 1)
}

fn definition(
    row: &Record,
    tv: bool,
    version: i64,
    unsupported: &mut Vec<Unsupported>,
) -> Result<Pending> {
    let (implementation, settings) = settings(row, unsupported).ok_or(INVALID)?;
    let profile = if !tv && version < 230 {
        "ProfileId"
    } else {
        "QualityProfileId"
    };
    let monitor = match (tv, row.get(if tv { "ShouldMonitor" } else { "Monitor" })) {
        (false, None) if version < 208 && !flag(row, "ShouldMonitor", true)? => Monitor::None,
        (_, None) | (true, Some(Value::Integer(1))) | (false, Some(Value::Integer(0))) => {
            Monitor::All
        }
        (false, Some(Value::Integer(1))) => Monitor::MovieAndCollection,
        (false, Some(Value::Integer(2))) | (true, Some(Value::Integer(12))) => Monitor::None,
        (true, Some(Value::Integer(2))) => Monitor::Future,
        (true, Some(Value::Integer(3))) => Monitor::Missing,
        (true, Some(Value::Integer(4))) => Monitor::Existing,
        (true, Some(Value::Integer(5))) => Monitor::FirstSeason,
        (true, Some(Value::Integer(6))) => Monitor::LastSeason,
        (true, Some(Value::Integer(8))) => Monitor::Pilot,
        (true, Some(Value::Integer(9))) => Monitor::Recent,
        (true, Some(Value::Integer(10))) => Monitor::MonitorSpecials,
        (true, Some(Value::Integer(11))) => Monitor::UnmonitorSpecials,
        _ => return Err(INVALID),
    };
    let root = match row.get("RootFolderPath") {
        None | Some(Value::Null) => None,
        Some(Value::Text(path)) if path.is_empty() => None,
        Some(Value::Text(path)) => Some(normalized_path(path).ok_or(INVALID)?),
        _ => return Err(INVALID),
    };
    let input = ImportListInput {
        name: text(row, "Name")?.to_owned(),
        implementation: implementation.into(),
        settings,
        media_type: if tv {
            MediaDomain::Tv
        } else {
            MediaDomain::Movies
        },
        enabled: false,
        enable_automatic_add: flag(
            row,
            if tv {
                "EnableAutomaticAdd"
            } else {
                "EnableAuto"
            },
            false,
        )?,
        search_on_add: flag(
            row,
            if tv {
                "SearchForMissingEpisodes"
            } else {
                "SearchOnAdd"
            },
            false,
        )?,
        monitor,
        monitor_new_items: match row.get("MonitorNewItems") {
            None => None,
            Some(Value::Integer(0)) => Some(NewItems::All),
            Some(Value::Integer(1)) => Some(NewItems::None),
            _ => return Err(INVALID),
        },
        tag_existing: tv.then_some(crate::import_lists::model::TagExisting::None),
        series_type: match row.get("SeriesType") {
            None => None,
            Some(Value::Integer(0)) => Some(SeriesType::Standard),
            Some(Value::Integer(1)) => Some(SeriesType::Daily),
            Some(Value::Integer(2)) => Some(SeriesType::Anime),
            _ => return Err(INVALID),
        },
        minimum_availability: match row.get("MinimumAvailability") {
            None => None,
            Some(Value::Integer(0)) => Some(Availability::Tba),
            Some(Value::Integer(1)) => Some(Availability::Announced),
            Some(Value::Integer(2)) => Some(Availability::InCinemas),
            Some(Value::Integer(3)) => Some(Availability::Released),
            _ => return Err(INVALID),
        },
        season_folder: if tv {
            Some(flag(row, "SeasonFolder", true)?)
        } else {
            None
        },
        quality_profile_id: if row.contains_key(profile) {
            optional_id(row, profile)?
        } else {
            None
        },
        root_folder_id: None,
        tag_ids: match row.get("Tags") {
            None | Some(Value::Null) => vec![],
            Some(Value::Text(s)) => serde_json::from_str(s).map_err(|_| INVALID)?,
            _ => return Err(INVALID),
        },
        interval_minutes: None,
        revision: None,
        secrets: BTreeMap::new(),
    };
    Ok(Pending {
        input,
        root,
        items: vec![],
    })
}

fn item(row: &Record) -> Result<ListItem> {
    let id = |key| {
        if row.contains_key(key) {
            let value = optional_id(row, key)?;
            if value.is_some_and(|n| n > 9_007_199_254_740_991 || (key == "Year" && n > 9999)) {
                return Err(INVALID);
            }
            Ok(value)
        } else {
            Ok(None)
        }
    };
    let imdb_id = match row.get("ImdbId") {
        None | Some(Value::Null) => None,
        Some(Value::Text(s)) if s.is_empty() => None,
        Some(Value::Text(s)) => Some(native::valid_imdb(s).ok_or(INVALID)?.to_owned()),
        _ => return Err(INVALID),
    };
    let title = text(row, "Title")?;
    if title.len() > 1024 {
        return Err(INVALID);
    }
    Ok(ListItem {
        tvdb_id: id("TvdbId")?,
        tmdb_id: id("TmdbId")?,
        imdb_id,
        title: title.into(),
        year: id("Year")?,
        anime_id: id("AniListId")?
            .map(|id| ("anilist", id))
            .or(id("MalId")?.map(|id| ("mal", id))),
    })
}

pub(super) fn read(
    source: &Source,
    app: Application,
    u: &mut Vec<Unsupported>,
) -> Result<BTreeMap<i64, Pending>> {
    let mut lists = BTreeMap::new();
    let Some(table) = source.tables.get(LISTS) else {
        return Ok(lists);
    };
    if table.rows.len() > MAX_LISTS as usize {
        return Ok(lists);
    }
    let tv = matches!(app, Application::Sonarr);
    let items = if tv {
        "ImportListItems"
    } else {
        "ImportListMovies"
    };
    for entry in u.iter_mut() {
        if entry.table == LISTS {
            entry.columns.retain(|c| {
                if !tv && source.version < 230 && c == "ProfileId" {
                    return false;
                }
                !matches!(
                    c.as_str(),
                    "Id" | "Name"
                        | "Implementation"
                        | "Settings"
                        | "Tags"
                        | "QualityProfileId"
                        | "RootFolderPath"
                        | "EnableAutomaticAdd"
                        | "EnableAuto"
                        | "SearchForMissingEpisodes"
                        | "SearchOnAdd"
                        | "ShouldMonitor"
                        | "Monitor"
                        | "MonitorNewItems"
                        | "MinimumAvailability"
                        | "SeriesType"
                        | "SeasonFolder"
                )
            });
        } else if entry.table == items {
            entry.columns.retain(|c| {
                if tv {
                    !matches!(
                        c.as_str(),
                        "Id" | "ImportListId" | "Title" | "Year" | "TvdbId" | "TmdbId" | "ImdbId"
                    )
                } else {
                    !matches!(c.as_str(), "Id" | "ListId" | "MovieMetadataId")
                }
            });
        }
    }
    u.retain(|entry| !entry.columns.is_empty());
    for row in &table.rows {
        match definition(row, tv, source.version, u) {
            Ok(list) => {
                if lists.insert(positive(row, "Id")?, list).is_some() {
                    return Err(INVALID);
                }
            }
            Err(_) => issue(
                u,
                LISTS,
                "Implementation or settings (list not reconstructed)",
            ),
        }
    }
    let Some(rows) = source.tables.get(items) else {
        return Ok(lists);
    };
    let mut metadata = BTreeMap::new();
    if !tv && let Some(table) = source.tables.get("MovieMetadata") {
        for row in &table.rows {
            metadata.insert(positive(row, "Id")?, row);
        }
    }
    for row in &rows.rows {
        let list = positive(row, if tv { "ImportListId" } else { "ListId" })
            .ok()
            .and_then(|id| lists.get_mut(&id));
        let record = if tv {
            Some(row)
        } else {
            positive(row, "MovieMetadataId")
                .ok()
                .and_then(|id| metadata.get(&id).copied())
        };
        if let (Some(list), Some(record)) = (list, record)
            && let Ok(item) = item(record)
        {
            if list.items.len() >= MAX_ITEMS {
                return Err(ImportError("snapshot exceeds list membership limit"));
            }
            list.items.push(item);
        } else {
            issue(u, items, "Unmapped list or item");
        }
    }
    Ok(lists)
}

pub(super) async fn write(
    tx: &Connection,
    lists: BTreeMap<i64, Pending>,
    report: &mut Report,
) -> Result<()> {
    if lists.is_empty() {
        return Ok(());
    }
    let app = report.application.name();
    let mut mappings = tx.query("SELECT destination_table,source_id,destination_id FROM snapshot_mappings WHERE application=? AND fingerprint=? AND destination_table IN ('tags','quality_profiles')",params![app, report.fingerprint.as_str()]).await?;
    let mut tags = BTreeMap::new();
    let mut profiles = BTreeMap::new();
    while let Some(row) = mappings.next().await? {
        let map = if row.get::<String>(0)? == "tags" {
            &mut tags
        } else {
            &mut profiles
        };
        map.insert(row.get::<i64>(1)?, row.get::<i64>(2)?);
    }
    for (
        source_id,
        Pending {
            mut input,
            root,
            items,
        },
    ) in lists
    {
        let media = store::domain_name(input.media_type);
        // snapshot_mappings stores integer destinations. Use a stable, application-scoped
        // UUID for this text key so replays never overwrite a locally edited or synced list.
        let identity = format!("{app}:{}:import_lists:{source_id}", report.fingerprint);
        let digest = ring::digest::digest(&ring::digest::SHA256, identity.as_bytes());
        let bytes = digest.as_ref()[..16].try_into().map_err(|_| INVALID)?;
        let id = Builder::from_bytes(bytes)
            .with_variant(Variant::RFC4122)
            .with_version(Version::Custom)
            .into_uuid()
            .to_string();
        if let Some(row) = tx
            .query(
                "SELECT id FROM import_lists WHERE id=?1 OR (media_type=?2 AND lower(name)=lower(?3)) ORDER BY id=?1 DESC",
                params![id.as_str(), media, input.name.as_str()],
            )
            .await?
            .next()
            .await?
        {
            if row.get::<String>(0)? == id {
                report.duplicates += 1;
            } else {
                report.conflicts += 1;
            }
            continue;
        }
        let Some(mapped) = input
            .tag_ids
            .iter()
            .map(|id| tags.get(id).copied())
            .collect::<Option<Vec<_>>>()
        else {
            issue(
                &mut report.unsupported,
                LISTS,
                "Tags (unmapped; list not reconstructed)",
            );
            continue;
        };
        input.tag_ids = mapped;
        if let Some(profile) = input.quality_profile_id {
            let Some(id) = profiles.get(&profile) else {
                issue(
                    &mut report.unsupported,
                    LISTS,
                    "QualityProfileId (unmapped; list not reconstructed)",
                );
                continue;
            };
            input.quality_profile_id = Some(*id);
        }
        if let Some(path) = root {
            let Some(row) = tx
                .query(
                    "SELECT id FROM root_folders WHERE media_type=? AND path=?",
                    params![media, path],
                )
                .await?
                .next()
                .await?
            else {
                issue(
                    &mut report.unsupported,
                    LISTS,
                    "RootFolderPath (unmapped; list not reconstructed)",
                );
                continue;
            };
            input.root_folder_id = Some(row.get(0)?);
        }
        let Ok(validated) = store::validate(&input, &Default::default()) else {
            issue(
                &mut report.unsupported,
                LISTS,
                "Settings (invalid or credentials required; list not reconstructed)",
            );
            continue;
        };
        let items = native::finish(input.media_type, items).map_err(|_| INVALID)?;
        store::Store::insert_snapshot(tx, &id, validated)
            .await
            .map_err(|_| INVALID)?;
        report.mapped += 1;
        let now = store::now();
        for (seq, item) in items.into_iter().enumerate() {
            let key = native::item_key(input.media_type, &item);
            tx.execute("INSERT INTO import_list_items(list_id,key,seq,tvdb_id,tmdb_id,imdb_id,title,year,updated_at) VALUES(?,?,?,?,?,?,?,?,?)",params![id.as_str(),key,seq as i64,item.tvdb_id,item.tmdb_id,item.imdb_id,item.title,item.year,now]).await?;
            report.mapped += 1;
        }
    }
    Ok(())
}
