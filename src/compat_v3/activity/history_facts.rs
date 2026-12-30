//! Enrich only the selected page. A current file with a reused ID is not evidence of a past import.
use super::*;
use crate::{qualities, quality_profiles, search::parser};

pub(super) struct Facts {
    qualities: Vec<qualities::Definition>,
    rows: BTreeMap<usize, Value>,
    thresholds: BTreeMap<i64, Option<quality_profiles::QualityThreshold>>,
}

impl Facts {
    pub(super) async fn load(app: &Application, events: &[HistoryEvent]) -> Result<Self> {
        let mut keys = Vec::with_capacity(events.len());
        for (index, event) in events.iter().enumerate() {
            let (target, operation, receipt) = match event {
                HistoryEvent::NativeImport(e) => (&e.target, Some(e.id), None),
                HistoryEvent::NativeBlocked(e) => {
                    (&e.receipt.target, None, Some(e.receipt.receipt_id))
                }
                HistoryEvent::NativeGrab(e) | HistoryEvent::NativeFailure(e) => {
                    (&e.target, None, Some(e.receipt_id))
                }
                HistoryEvent::NativeDeletion(e) => (&e.target, None, None),
                HistoryEvent::SourceSnapshot(e) => (&e.target, None, None),
            };
            let id = match target {
                MediaTarget::Movie(id) | MediaTarget::Episode(id) => id,
            };
            keys.push(json!([index, operation, receipt, id]));
        }
        Self::lookup(app, keys).await
    }

    pub(super) async fn blocklist(
        app: &Application,
        entries: &[blocklist::BlocklistEntry],
    ) -> Result<Self> {
        let keys = entries
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| match &entry.id {
                blocklist::BlocklistIdentity::Failure(id) => {
                    Some(json!([index, null, id.receipt_id, null]))
                }
                blocklist::BlocklistIdentity::Snapshot(_) => None,
            })
            .collect();
        Self::lookup(app, keys).await
    }

    async fn lookup(app: &Application, keys: Vec<Value>) -> Result<Self> {
        let mut rows = BTreeMap::<usize, Value>::new();
        let conn = app.db.connect().await?;
        let c = conn.transaction().await?;
        let qualities = qualities::fetch(&c, app.media(), false)
            .await
            .map_err(|_| unavailable())?;
        if !keys.is_empty() {
            let mut result=c.query(
                "WITH page AS (SELECT value->>0 AS ordinal,value->>1 AS operation,value->>2 AS receipt,value->>3 AS target FROM json_each(?1))
                SELECT page.ordinal,json_object(
                    'series',e.series_id,'profile',l.quality_profile_id,
                    'title',r.title,'hash',r.observed_hash,'indexer',i.name,'client',p.name,'manual',fail.manual,
                    'quality',coalesce(a.quality_id,f.quality_id,json_extract(g.match_json,'$.quality_id'),json_extract(s.decision_json,'$.quality_id')),
                    'revision',json(coalesce(a.revision_json,f.revision_json,json_extract(r.comparison_facts_json,'$.revision.value'))),
                    'evidence',json(coalesce(f.comparison_facts_json,json_extract(a.provenance_json,'$.comparison_facts'),r.comparison_facts_json)),
                    'score',json_extract(s.decision_json,'$.custom_formats.score'),
                    'formats',(SELECT json_group_array(json_object('id',cf.id,'name',cf.name))
                        FROM json_each(s.decision_json,'$.custom_formats.format_ids') j
                        JOIN custom_formats cf ON cf.id=j.value AND cf.media_type=?2))
                FROM page
                LEFT JOIN episodes e ON ?2='tv' AND e.id=page.target
                LEFT JOIN library_settings l ON l.media_type=?2 AND
                    ((?2='tv' AND l.series_id=e.series_id) OR (?2='movies' AND l.movie_id=page.target))
                LEFT JOIN rss_candidate_imports a ON a.operation_id=page.operation
                LEFT JOIN scan_import_facts f ON f.operation_id=page.operation
                LEFT JOIN downloaded_scan_commands d ON d.id=f.command_id
                LEFT JOIN rss_candidates r ON r.id=coalesce(page.receipt,a.candidate_id,d.candidate_id) AND r.media_type=?2
                LEFT JOIN search_results s ON s.id=r.search_result_id
                LEFT JOIN search_movie_grabs g ON g.result_id=s.id
                LEFT JOIN providers i ON i.id=r.indexer_id
                LEFT JOIN providers p ON p.id=r.client_id
                LEFT JOIN download_failures fail ON fail.candidate_id=r.id",
                libsql::params![json!(keys).to_string(),app.media()]).await?;
            while let Some(row) = result.next().await? {
                rows.insert(
                    row.get::<i64>(0)? as usize,
                    serde_json::from_str(&row.get::<String>(1)?).map_err(|_| unavailable())?,
                );
            }
        }
        if rows.len() != keys.len() {
            return Err(unavailable());
        }
        let mut thresholds = BTreeMap::new();
        for id in rows.values().filter_map(|v| v["profile"].as_i64()) {
            if let std::collections::btree_map::Entry::Vacant(entry) = thresholds.entry(id) {
                let profile = quality_profiles::fetch(&c, app.media(), id)
                    .await
                    .map_err(|_| unavailable())?;
                entry.insert(quality_profiles::quality_threshold(&profile));
            }
        }
        c.commit().await?;
        Ok(Self {
            qualities,
            rows,
            thresholds,
        })
    }

    pub(super) fn series(&self, index: usize) -> Result<i32> {
        wire_id(
            self.rows[&index]["series"]
                .as_i64()
                .ok_or_else(unavailable)?,
        )
    }

    pub(super) fn fill(
        &self,
        app: &Application,
        index: usize,
        event: &HistoryEvent,
        row: &mut Value,
    ) {
        let facts = &self.rows[&index];
        let evidence = &facts["evidence"];
        let mut quality = facts["quality"].as_i64();
        let mut revision = facts["revision"].clone();
        let mut languages = evidence["languages"].clone();
        match event {
            HistoryEvent::NativeImport(e) => {
                row["sourceTitle"] = facts["title"]
                    .as_str()
                    .or_else(|| evidence["title"].as_str())
                    .map_or_else(|| basename(&e.source), Value::from);
                if facts["hash"].is_string() {
                    row["downloadId"] = json!(facts["hash"].as_str().map(super::download_id));
                }
                row["data"]["droppedPath"] = json!(e.source);
                row["data"]["importedPath"] = json!(e.destination);
            }
            HistoryEvent::NativeDeletion(e) => row["sourceTitle"] = basename(&e.path),
            HistoryEvent::SourceSnapshot(e) => {
                if let Some(q) = &e.quality {
                    quality = Some(q.quality_id);
                    revision = json!(q.revision);
                }
                languages = json!(e.languages);
                if e.source_title.is_none() {
                    row["sourceTitle"] = json!("");
                }
            }
            // Never read for V3, which has no event type for it.
            HistoryEvent::NativeBlocked(_) => {}
            HistoryEvent::NativeGrab(_) | HistoryEvent::NativeFailure(_) => {
                row["data"]["indexer"] = json!(facts["indexer"].as_str().unwrap_or_default());
                row["data"]["downloadClient"] = json!(facts["client"].as_str().unwrap_or_default());
                row["data"]["size"] =
                    json!(evidence["size"].as_u64().unwrap_or_default().to_string());
                if matches!(event, HistoryEvent::NativeFailure(_)) {
                    row["data"]["message"] = json!(if facts["manual"] == 1 {
                        "Manually marked as failed"
                    } else {
                        "Download failed"
                    });
                }
            }
        }
        let title = row["sourceTitle"].as_str().unwrap_or_default();
        let group = evidence["release_group"]
            .as_str()
            .or_else(|| parser::release_group(title, app.is_tv()))
            .unwrap_or_default()
            .to_owned();
        let model = self.release(app, row, facts, quality, revision, languages);
        // Compare event quality against today's profile, just like the V3 file resource.
        let threshold = facts["profile"]
            .as_i64()
            .and_then(|id| self.thresholds.get(&id))
            .and_then(Option::as_ref);
        row["qualityCutoffNotMet"] = json!(threshold.zip(model).is_some_and(|(t, q)| {
            t.ranks
                .iter()
                .any(|(id, rank)| *id == q.quality.id && *rank < t.threshold)
        }));
        if !group.is_empty()
            || matches!(
                event,
                HistoryEvent::NativeGrab(_) | HistoryEvent::NativeFailure(_)
            )
        {
            row["data"]["releaseGroup"] = json!(group);
        }
    }

    pub(super) fn fill_blocklist(
        &self,
        app: &Application,
        index: usize,
        entry: &blocklist::BlocklistEntry,
        row: &mut Value,
    ) {
        let facts = self.rows.get(&index).unwrap_or(&Value::Null);
        let quality = entry
            .quality
            .as_ref()
            .map(|q| q.quality_id)
            .or_else(|| facts["quality"].as_i64());
        let revision = entry
            .quality
            .as_ref()
            .map_or_else(|| facts["revision"].clone(), |q| json!(q.revision));
        let languages = entry
            .languages
            .as_ref()
            .map_or_else(|| facts["evidence"]["languages"].clone(), |ids| json!(ids));
        self.release(app, row, facts, quality, revision, languages);
    }

    fn release(
        &self,
        app: &Application,
        row: &mut Value,
        facts: &Value,
        quality: Option<i64>,
        mut revision: Value,
        mut languages: Value,
    ) -> Option<&qualities::Definition> {
        let title = row["sourceTitle"].as_str().unwrap_or_default();
        let parsed = parser::parse(title, app.is_tv()).ok();
        if languages.is_null()
            && let Some(parsed) = &parsed
        {
            languages =
                json!(crate::custom_formats::parsed(title, parsed, app.is_tv(), None).languages);
        }
        if revision.is_null()
            && let Some(parsed) = &parsed
        {
            revision = json!(parsed.revision);
        }
        let name = parsed.as_ref().and_then(|p| p.quality_name.as_deref());
        let model = self.qualities.iter().find(|d| {
            quality.map_or(Some(d.quality.name.as_str()) == name, |id| {
                d.quality.id == id
            })
        });
        let definition=model.map(|d|json!(d.quality)).unwrap_or_else(||json!({"id":quality.unwrap_or(0),"name":"Unknown","source":"unknown","resolution":0}));
        row["quality"] = json!({"quality":definition,"revision":{"version":revision["version"].as_i64().unwrap_or(1),"real":revision["real"].as_i64().unwrap_or(0),"isRepack":revision["is_repack"].as_bool().unwrap_or(false)}});
        row["languages"] = Value::Array(
            crate::languages::language_choices(app.domain)
                .into_iter()
                .filter(|(id, _)| {
                    languages
                        .as_array()
                        .is_some_and(|ids| ids.iter().any(|v| v == id))
                })
                .map(catalog::language_item)
                .collect(),
        );
        row["customFormats"] = facts.get("formats").cloned().unwrap_or_else(|| json!([]));
        row["customFormatScore"] = json!(facts["score"].as_i64().unwrap_or_default());
        model
    }
}

fn basename(path: &str) -> Value {
    json!(
        std::path::Path::new(path)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
    )
}

#[cfg(all(test, unix))]
#[test]
fn unix_history_keeps_literal_backslashes() {
    assert_eq!(basename(r"/library/weird\name.mkv"), r"weird\name.mkv");
}
