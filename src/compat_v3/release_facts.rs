//! Quality, languages, group and custom formats of a release, read from its name with the
//! native parser. Queue and history records show the same facts as a decision would use.
use super::*;
use crate::{custom_formats as formats, db::custom_formats::FormatScore, qualities};
use libsql::Connection;
use std::collections::{BTreeMap, BTreeSet};

struct Policy {
    scores: Vec<FormatScore>,
    original_language: Option<i64>,
}
pub(super) struct ReleaseFacts {
    domain: MediaDomain,
    qualities: Vec<qualities::Definition>,
    formats: Vec<formats::Format>,
    policies: BTreeMap<i64, Policy>,
}
impl ReleaseFacts {
    /// Load the catalogs once for the titles that own the records of one response.
    pub(super) async fn load(
        c: &Connection,
        app: &Application,
        owners: BTreeSet<i64>,
    ) -> Result<Self> {
        let unavailable = || Failure::new(StatusCode::SERVICE_UNAVAILABLE);
        let qualities = qualities::fetch(c, app.media(), false)
            .await
            .map_err(|_| unavailable())?;
        let formats = formats::catalog(c, app.domain)
            .await
            .map_err(|_| unavailable())?;
        let sql = if app.is_tv() {
            "SELECT s.id,l.quality_profile_id,s.original_language FROM series s
             JOIN library_settings l ON l.series_id=s.id
             WHERE s.id IN (SELECT value FROM json_each(?))"
        } else {
            "SELECT m.id,l.quality_profile_id,d.original_language FROM movies m
             JOIN movie_metadata d ON d.id=m.metadata_id JOIN library_settings l ON l.movie_id=m.id
             WHERE m.id IN (SELECT value FROM json_each(?))"
        };
        let mut found = Vec::new();
        if !formats.is_empty() && !owners.is_empty() {
            let mut rows = c.query(sql, [json!(owners).to_string()]).await?;
            while let Some(row) = rows.next().await? {
                found.push((
                    row.get::<i64>(0)?,
                    row.get::<Option<i64>>(1)?,
                    row.get::<Option<i64>>(2)?,
                ));
            }
        }
        let mut profiles = BTreeMap::new();
        let mut policies = BTreeMap::new();
        for (owner, profile, original_language) in found {
            let Some(profile) = profile else { continue };
            if let std::collections::btree_map::Entry::Vacant(slot) = profiles.entry(profile) {
                let loaded = crate::quality_profiles::fetch(c, app.media(), profile)
                    .await
                    .map_err(|_| unavailable())?;
                slot.insert(loaded.policy.map(|p| p.format_items).unwrap_or_default());
            }
            policies.insert(
                owner,
                Policy {
                    scores: profiles[&profile].clone(),
                    original_language,
                },
            );
        }
        Ok(Self {
            domain: app.domain,
            qualities,
            formats,
            policies,
        })
    }
    /// Add the facts to `row`. Unrecognized names keep the empty upstream values.
    pub(super) async fn describe(
        &self,
        row: &mut Value,
        title: &str,
        size: Option<u64>,
        owner: Option<i64>,
    ) {
        let tv = self.domain == MediaDomain::Tv;
        row["quality"] = json!({"quality":{"id":0,"name":"Unknown","source":"unknown","resolution":0},
            "revision":{"version":1,"real":0,"isRepack":false}});
        row["languages"] = json!([]);
        row["customFormats"] = json!([]);
        row["customFormatScore"] = json!(0);
        let Ok(parsed) = crate::search::parser::parse(title, tv) else {
            return;
        };
        let definition = parsed.quality_name.as_ref().and_then(|name| {
            self.qualities
                .iter()
                .find(|d| d.quality.name.eq_ignore_ascii_case(name))
        });
        if let Some(definition) = definition {
            row["quality"]["quality"] = json!(definition.quality);
        }
        if let Some(rev) = &parsed.revision {
            row["quality"]["revision"] =
                json!({"version":rev.version,"real":rev.real,"isRepack":rev.is_repack});
        }
        let mut evidence = formats::parsed(title, &parsed, tv, size);
        row["releaseGroup"] = json!(evidence.release_group);
        let spoken = evidence.languages.clone().unwrap_or_default();
        row["languages"] = crate::languages::language_choices(self.domain)
            .into_iter()
            .filter(|(id, _)| spoken.contains(id))
            .map(catalog::language_item)
            .collect();
        let Some(policy) = owner.and_then(|id| self.policies.get(&id)) else {
            return;
        };
        if let Some(q) = definition.map(|d| &d.quality) {
            let Ok(facts) =
                formats::structured_quality(&q.source, q.resolution, q.modifier.as_deref(), tv)
            else {
                return;
            };
            (evidence.source, evidence.resolution, evidence.modifier) = facts;
        }
        let score = formats::score(
            &self.formats,
            self.domain,
            evidence,
            policy.original_language,
            policy.scores.clone(),
            false,
        )
        .await;
        // A busy matcher leaves the display fields empty instead of failing the whole list.
        let Ok(score) = score else { return };
        row["customFormats"] = self
            .formats
            .iter()
            .filter(|f| score.format_ids.contains(&f.id))
            .map(|f| json!({"id":f.id,"name":f.definition.name}))
            .collect();
        row["customFormatScore"] = json!(score.score);
    }
}
