//! The same scalar expressions drive sorting, saved filters and optional page columns.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub(super) enum LibrarySort {
    Title,
    Year,
    Added,
    Profile,
    Monitoring,
    Files,
    Status,
    Path,
    Size,
    Genres,
    Rating,
    Certification,
    OriginalLanguage,
    Tags,
    ReleaseGroups,
    Qualities,
    Languages,
    Missing,
    Network,
    NextAiring,
    PreviousAiring,
    Seasons,
    LatestSeason,
    Episodes,
    Progress,
    AverageSize,
    Studio,
    Collection,
    InCinemas,
    DigitalRelease,
    PhysicalRelease,
    ReleaseDate,
    OriginalTitle,
    Wanted,
    HasFile,
    Available,
    CutoffUnmet,
    TmdbRating,
    ImdbRating,
    RottenTomatoesRating,
    TraktRating,
}

use LibrarySort::*;
impl LibrarySort {
    pub(super) fn validate(self, d: Domain) -> Result<()> {
        let valid = match self {
            Network | NextAiring | PreviousAiring | Seasons | LatestSeason | Episodes
            | Progress | AverageSize => d == Domain::Tv,
            Studio | Collection | InCinemas | DigitalRelease | PhysicalRelease | ReleaseDate
            | OriginalTitle | Wanted | HasFile | Available | CutoffUnmet | TmdbRating
            | ImdbRating | RottenTomatoesRating | TraktRating => d == Domain::Movies,
            _ => true,
        };
        valid
            .then_some(())
            .ok_or_else(|| bad("Field unavailable in this library"))
    }

    pub(super) fn date(self) -> bool {
        matches!(
            self,
            Added
                | NextAiring
                | PreviousAiring
                | InCinemas
                | DigitalRelease
                | PhysicalRelease
                | ReleaseDate
        )
    }

    pub(super) fn numeric(self) -> bool {
        matches!(
            self,
            Year | Files
                | Size
                | Rating
                | OriginalLanguage
                | Missing
                | Seasons
                | LatestSeason
                | Episodes
                | Progress
                | AverageSize
                | TmdbRating
                | ImdbRating
                | RottenTomatoesRating
                | TraktRating
                | Monitoring
                | Wanted
                | HasFile
                | Available
                | CutoffUnmet
        )
    }

    // List fields use JSON arrays for exact element matching, never substring matching on joined text.
    pub(super) fn list(self) -> bool {
        matches!(self, Genres | ReleaseGroups | Qualities | Languages | Tags)
    }

    pub(super) async fn order(self, c: &Connection, d: Domain) -> Result<String> {
        let sql = self.sql(c, d).await?;
        Ok(if self == Title {
            sort_title_sql(&sql)
        } else if self.date() {
            format!("julianday({sql})")
        } else if self.numeric() {
            sql
        } else {
            format!("{sql} COLLATE NOCASE")
        })
    }

    pub(super) async fn sql(self, c: &Connection, d: Domain) -> Result<String> {
        self.validate(d)?;
        let tv = d == Domain::Tv;
        let facts = if tv { "r" } else { "m" };
        let (media, tags, owner) = crate::tags::names(d);
        let files = |select: &str, extra: &str| {
            let kind = if tv { "episode" } else { "movie" };
            let active = crate::media_files::active_file_sql(media);
            format!(
                "(SELECT {select} FROM {kind}_files f LEFT JOIN file_metadata fm ON fm.{kind}_file_id=f.id AND fm.media_type='{media}' {extra} WHERE f.{owner}=r.id AND {active})"
            )
        };
        let missing = "NOT EXISTS(SELECT 1 FROM movie_files f WHERE f.movie_id=r.id)";
        Ok(match self {
            Title => format!("{facts}.title"),
            Year => format!("{facts}.year"),
            Status => format!("{facts}.status"),
            Self::Path => "r.path".into(),
            Monitoring => "r.monitored".into(),
            Added => "s.added".into(),
            Profile => "p.name".into(),
            Network => "r.network".into(),
            Studio => "m.studio".into(),
            OriginalTitle => "m.original_title".into(),
            OriginalLanguage => format!("{facts}.original_language"),
            Genres => format!("{facts}.genres_json"),
            Certification => format!("{facts}.certification"),
            Tags => format!("(SELECT json_group_array(t.label ORDER BY t.label) FROM {tags} link JOIN tags t ON t.id=link.tag_id AND t.media_type='{media}' WHERE link.{owner}=r.id)"),
            Rating if tv => "r.rating".into(),
            Rating => "json_extract(m.ratings_json,'$[0].value')".into(),
            TmdbRating | ImdbRating | RottenTomatoesRating | TraktRating => {
                let source = match self { TmdbRating => "tmdb", ImdbRating => "imdb", RottenTomatoesRating => "rottentomatoes", _ => "trakt" };
                format!("(SELECT json_extract(j.value,'$.value') FROM json_each(m.ratings_json) j WHERE json_extract(j.value,'$.source')='{source}')")
            }
            Files => files("count(*)", ""),
            Size => files("CASE WHEN count(*)=count(fm.size) THEN coalesce(sum(fm.size),0) END", ""),
            AverageSize => format!("{}/(SELECT nullif(count(episode_file_id),0) FROM episodes WHERE series_id=r.id)",files("CASE WHEN count(*)=count(fm.size) THEN sum(fm.size) END", "")),
            ReleaseGroups => files("json_group_array(DISTINCT fm.release_group ORDER BY fm.release_group) FILTER(WHERE fm.release_group IS NOT NULL)", ""),
            Qualities => files("json_group_array(DISTINCT fm.quality_id ORDER BY fm.quality_id) FILTER(WHERE fm.quality_id IS NOT NULL)", ""),
            Languages => files("json_group_array(DISTINCT j.value ORDER BY j.value)", "JOIN json_each(fm.languages_json) j"),
            NextAiring => "(SELECT air_date_utc FROM episodes WHERE series_id=r.id AND julianday(air_date_utc)>julianday('now') ORDER BY julianday(air_date_utc) LIMIT 1)".into(),
            PreviousAiring => "(SELECT air_date_utc FROM episodes WHERE series_id=r.id AND julianday(air_date_utc)<=julianday('now') ORDER BY julianday(air_date_utc) DESC LIMIT 1)".into(),
            Seasons => "(SELECT count(*) FROM seasons WHERE series_id=r.id AND number>0)".into(),
            LatestSeason => "(SELECT max(number) FROM seasons WHERE series_id=r.id AND number>0)".into(),
            Episodes | Progress | Missing if tv => {
                let pending = "episode_file_id IS NULL AND monitored=1 AND julianday(air_date_utc)<=julianday('now')";
                let count = format!("count(*) FILTER(WHERE episode_file_id IS NOT NULL OR ({pending}))");
                let select = match self {
                    Progress => format!("coalesce(round(100.0*count(episode_file_id)/nullif({count},0),2),100)"),
                    Missing => format!("count(*) FILTER(WHERE {pending})"),
                    _ => count,
                };
                format!("(SELECT {select} FROM episodes WHERE series_id=r.id)")
            }
            Episodes | Progress => unreachable!(),
            Missing => missing.into(),
            HasFile => format!("NOT ({missing})"),
            Available | Wanted => {
                // SQL equivalent of search::movie_available, before ordering and pagination.
                let available = "CASE
                    WHEN s.minimum_availability IN ('tba','announced') THEN 1
                    ELSE coalesce((CASE
                        WHEN s.minimum_availability='in_cinemas' AND m.in_cinemas IS NOT NULL THEN unixepoch(m.in_cinemas)
                        WHEN m.digital_release IS NULL AND m.physical_release IS NULL THEN unixepoch(m.in_cinemas)+90*86400
                        ELSE (SELECT min(unixepoch(value)) FROM json_each(json_array(m.digital_release,m.physical_release)))
                    END)+86400*coalesce((SELECT availability_delay_days FROM release_delay_policies WHERE media_type='movies'),0)<=unixepoch('now'),0) END";
                if self==Wanted {format!("(r.monitored=1 AND {missing} AND {available})")}else{available.into()}
            }
            CutoffUnmet => {
                let ranks = crate::wanted::movie_cutoff_ranks(c).await?;
                format!("EXISTS({ranks} SELECT 1 FROM movie_files f JOIN file_metadata fm ON fm.movie_file_id=f.id JOIN ranks k ON k.quality_id=fm.quality_id AND k.profile_id=s.quality_profile_id WHERE f.movie_id=r.id AND k.rank<k.threshold)")
            }
            Collection => "(SELECT min(mc.title) FROM movie_collection_members cm JOIN movie_collections mc ON mc.id=cm.collection_id WHERE cm.metadata_id=m.id)".into(),
            InCinemas => "m.in_cinemas".into(),
            DigitalRelease => "m.digital_release".into(),
            PhysicalRelease => "m.physical_release".into(),
            ReleaseDate => "(SELECT value FROM json_each(json_array(m.in_cinemas,m.digital_release,m.physical_release)) WHERE julianday(value) IS NOT NULL ORDER BY julianday(value) LIMIT 1)".into(),
        })
    }
}

pub(super) async fn project(
    c: &Connection,
    d: Domain,
    columns: &str,
    items: &mut [LibraryItem],
) -> Result<()> {
    let mut keys = BTreeMap::new();
    for key in columns.split(',') {
        let field: LibrarySort = serde_json::from_value(serde_json::Value::String(key.into()))
            .map_err(|_| bad("Unknown library column"))?;
        field.validate(d)?;
        if keys.insert(key, field).is_some() {
            return Err(bad("Duplicate library column"));
        }
    }
    if items.is_empty() {
        return Ok(());
    }
    let mut expressions = Vec::new();
    for field in keys.values() {
        let sql = field.sql(c, d).await?;
        expressions.push(if field.list() {
            format!("(SELECT group_concat(value,', ') FROM json_each({sql}))")
        } else {
            format!("CAST(({sql}) AS TEXT)")
        });
    }
    let join = if d == Domain::Tv {
        ""
    } else {
        "JOIN movie_metadata m ON m.id=r.metadata_id"
    };
    let sql = format!(
        "SELECT r.id,{} FROM {} r {join} LEFT JOIN library_settings s ON s.{}=r.id AND s.media_type='{}' LEFT JOIN quality_profiles p ON p.id=s.quality_profile_id AND p.media_type=s.media_type WHERE r.id IN ({})",
        expressions.join(","),
        d.table(),
        d.target(),
        d.name(),
        placeholders(items.len())
    );
    let mut by_id = items
        .iter_mut()
        .map(|i| (i.id, i))
        .collect::<BTreeMap<_, _>>();
    let mut rows = c
        .query(
            &sql,
            by_id
                .keys()
                .copied()
                .map(Value::Integer)
                .collect::<Vec<_>>(),
        )
        .await?;
    while let Some(row) = rows.next().await? {
        let item = by_id.remove(&row.get::<i64>(0)?).ok_or_else(missing)?;
        let mut values = BTreeMap::new();
        for (i, key) in keys.keys().enumerate() {
            values.insert((*key).to_owned(), row.get((i + 1) as i32)?);
        }
        item.columns = Some(values);
    }
    Ok(())
}
