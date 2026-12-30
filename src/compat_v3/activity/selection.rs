use super::*;

impl Args {
    pub(super) fn numbers(&mut self, key: &str, min: i32) -> Result<Vec<i64>> {
        let Some(raw) = self.take(key) else {
            return Ok(vec![]);
        };
        raw.split(',')
            .map(|part| {
                let id = parse_id(part.trim())?;
                if id < min {
                    return Err(bad());
                }
                Ok(i64::from(id))
            })
            .collect()
    }
}

#[derive(Default)]
pub(super) struct Selection {
    qualities: Vec<i64>,
    languages: Vec<i64>,
}
impl Selection {
    pub(super) fn take(args: &mut Args) -> Result<Self> {
        Ok(Self {
            qualities: args.numbers("quality", 0)?,
            languages: args.numbers("languages", 0)?,
        })
    }
    pub(super) fn active(&self) -> bool {
        !self.qualities.is_empty() || !self.languages.is_empty()
    }
    pub(super) fn matches(&self, row: &Value) -> bool {
        (self.qualities.is_empty()
            || row["quality"]["quality"]["id"]
                .as_i64()
                .is_some_and(|id| self.qualities.contains(&id)))
            && (self.languages.is_empty()
                || languages(row).any(|l| {
                    l["id"]
                        .as_i64()
                        .is_some_and(|id| self.languages.contains(&id))
                }))
    }
}
fn languages(row: &Value) -> impl Iterator<Item = &Value> {
    row["languages"].as_array().into_iter().flatten()
}

// Read only the sort column, never whole library embeds for the unpaged result.
#[derive(Default)]
pub(super) struct Titles {
    key: &'static str,
    values: BTreeMap<i64, String>,
}
impl Titles {
    pub(super) async fn load<'a>(
        c: &libsql::Connection,
        sort: &str,
        rows: impl Iterator<Item = &'a Value>,
    ) -> Result<Self> {
        let (key, table, column) = match sort {
            "series.sortTitle" => (
                "seriesId",
                "series t",
                crate::library::sort_title_sql("t.title"),
            ),
            "movies.sortTitle" | "movieMetadata.sortTitle" | "year" => (
                "movieId",
                "movies t JOIN movie_metadata m ON m.id=t.metadata_id",
                if sort == "year" {
                    "printf('%04d',m.year)".into()
                } else {
                    crate::library::sort_title_sql("m.title")
                },
            ),
            "episode.title" | "episodes.title" => {
                ("episodeId", "episodes t", "lower(t.title)".into())
            }
            "episode.airDateUtc" | "episodes.airDateUtc" => {
                ("episodeId", "episodes t", "t.air_date_utc".into())
            }
            "episode" => (
                "episodeId",
                "episodes t",
                "printf('%010d:%010d',t.season,t.number)".into(),
            ),
            _ => return Ok(Self::default()),
        };
        let ids: Vec<_> = rows.filter_map(|r| r[key].as_i64()).collect();
        let mut result = c.query(&format!("SELECT t.id,{column} FROM {table} WHERE t.id IN (SELECT value FROM json_each(?))"), [json!(ids).to_string()]).await?;
        let mut values = BTreeMap::new();
        while let Some(row) = result.next().await? {
            if let Some(value) = row.get::<Option<String>>(1)? {
                values.insert(row.get(0)?, value);
            }
        }
        Ok(Self { key, values })
    }
    pub(super) fn compare(&self, sort: &str, a: &Value, b: &Value) -> std::cmp::Ordering {
        let title = |r: &Value| r[self.key].as_i64().and_then(|id| self.values.get(&id));
        let quality = |r: &Value| {
            let q = &r["quality"];
            (
                q["quality"]["resolution"].as_i64(),
                q["quality"]["id"].as_i64(),
                q["revision"]["real"].as_i64(),
                q["revision"]["version"].as_i64(),
            )
        };
        match sort {
            "quality" => quality(a).cmp(&quality(b)),
            "language" | "languages" => languages(a)
                .map(|v| v["name"].as_str())
                .cmp(languages(b).map(|v| v["name"].as_str())),
            _ if !self.key.is_empty() => title(a).cmp(&title(b)),
            _ => a[sort].as_str().cmp(&b[sort].as_str()),
        }
    }
}
