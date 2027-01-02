//! Options carried by the application-specific provider controllers.
//! A removal preference alone never authorizes a destructive client action.
use super::*;
use administration::{ProviderFilter, ProviderKind};

#[derive(Default, Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct TransportPreferences {
    pub season_search_maximum_single_episode_age: Option<i32>,
    pub remove_completed_downloads: Option<bool>,
    pub remove_failed_downloads: Option<bool>,
    /// Sent as provider fields, so the V3 adapter fills it in. `None` keeps what is stored.
    #[serde(skip)]
    pub seed: Option<SeedCriteria>,
}

impl TransportPreferences {
    pub fn validate(self, domain: MediaDomain, kind: ProviderKind) -> Result<()> {
        if self
            .season_search_maximum_single_episode_age
            .is_some_and(|age| {
                age < 0 || domain != MediaDomain::Tv || kind != ProviderKind::Indexer
            })
            || (kind != ProviderKind::DownloadClient
                && (self.remove_completed_downloads.is_some()
                    || self.remove_failed_downloads.is_some()))
        {
            return Err(bad());
        }
        Ok(())
    }

    pub async fn read(c: &Connection, id: &str, media: &str) -> Result<Self> {
        let row = c.query(
            "SELECT season_search_age,remove_completed,remove_failed FROM transport_preferences WHERE provider_id=? AND media_type=?",
            params![id,media],
        ).await?.next().await?;
        let seed = SeedCriteria::read(c, id, media).await?;
        let seed = (seed != SeedCriteria::default()).then_some(seed);
        match row {
            Some(r) => Ok(Self {
                season_search_maximum_single_episode_age: r
                    .get::<Option<i64>>(0)?
                    .map(|v| i32::try_from(v).map_err(|_| corrupt()))
                    .transpose()?,
                remove_completed_downloads: r
                    .get::<Option<i64>>(1)?
                    .map(stored_bool)
                    .transpose()?,
                remove_failed_downloads: r.get::<Option<i64>>(2)?.map(stored_bool).transpose()?,
                seed,
            }),
            None => Ok(Self {
                seed,
                ..Self::default()
            }),
        }
    }

    pub(super) async fn store(self, c: &Connection, id: &str, media: &str) -> Result<()> {
        if let Some(seed) = self.seed {
            seed.store(c, id, media).await?;
        }
        if (Self { seed: None, ..self }) == Self::default() {
            return Ok(());
        }
        let previous = Self::read(c, id, media).await?;
        let age = self.season_search_maximum_single_episode_age;
        let removal = |new: Option<bool>, old: Option<bool>| {
            age.is_none()
                .then(|| i64::from(new.or(old).unwrap_or(true)))
        };
        c.execute(
            "INSERT OR REPLACE INTO transport_preferences(provider_id,media_type,season_search_age,remove_completed,remove_failed)
             SELECT provider_id,media_type,?,?,? FROM provider_scopes WHERE provider_id=? AND media_type=?",
            params![age.map(i64::from),removal(self.remove_completed_downloads,previous.remove_completed_downloads),
                removal(self.remove_failed_downloads,previous.remove_failed_downloads),id,media],
        ).await?;
        Ok(())
    }
}

impl Context {
    pub(super) async fn save_native_preferences(
        &self,
        tx: &Connection,
        id: &str,
        input: &ProviderInput,
    ) -> Result<()> {
        if self.mounted_domain.is_some() {
            return Ok(());
        }
        if input.settings.is_download_client() {
            if input.remove_completed_downloads.is_some() || input.remove_failed_downloads.is_some()
            {
                let prefs = TransportPreferences {
                    season_search_maximum_single_episode_age: None,
                    remove_completed_downloads: input.remove_completed_downloads,
                    remove_failed_downloads: input.remove_failed_downloads,
                    seed: None,
                };
                for domain in input.settings.client_domains() {
                    let media = match domain {
                        MediaDomain::Tv => "tv",
                        MediaDomain::Movies => "movies",
                    };
                    prefs.store(tx, id, media).await?;
                }
            }
            return Ok(());
        }
        let (serves_tv, serves_movies) = input.settings.indexer_domains();
        if serves_tv && let Some(age) = input.season_search_maximum_single_episode_age {
            let prefs = TransportPreferences {
                season_search_maximum_single_episode_age: Some(age),
                remove_completed_downloads: None,
                remove_failed_downloads: None,
                seed: None,
            };
            prefs.store(tx, id, "tv").await?;
        }
        match input.seed_criteria {
            Change::Missing => {}
            Change::Null => {
                for (present, media) in [(serves_tv, "tv"), (serves_movies, "movies")] {
                    if present {
                        SeedCriteria::default().store(tx, id, media).await?;
                    }
                }
            }
            Change::Value(seed) => {
                for (present, domain, media) in [
                    (serves_tv, MediaDomain::Tv, "tv"),
                    (serves_movies, MediaDomain::Movies, "movies"),
                ] {
                    if present {
                        seed.for_domain(domain).store(tx, id, media).await?;
                    }
                }
            }
        }
        Ok(())
    }

    pub(super) async fn save_mounted(
        &self,
        tx: &Connection,
        id: &str,
        tags: Option<Vec<i64>>,
        preferences: TransportPreferences,
    ) -> Result<()> {
        let Some(media_type) = self.mounted_domain else {
            return Ok(());
        };
        let filter = ProviderFilter {
            media_type,
            kind: ProviderKind::Indexer,
        };
        if let Some(ids) = tags {
            administration::apply_tags(
                tx,
                filter,
                id,
                &crate::tags::Assignment {
                    ids,
                    mode: crate::tags::Mode::Replace,
                },
            )
            .await?;
        }
        preferences.store(tx, id, filter.media()).await
    }

    /// Check scope safety before a V3 save probe. The writer repeats these
    /// checks after the network call, under its revision lock.
    pub(crate) async fn changed(
        &self,
        draft: &draft::ProviderDraftInput,
        tags: Option<&[i64]>,
        preferences: TransportPreferences,
    ) -> Result<bool> {
        let Some(source) = draft.source else {
            return Ok(true);
        };
        let conn = self.db.connect().await?;
        let tx = conn.transaction().await?;
        let id = source.id.to_string();
        let old = read_public(&tx, &id).await?;
        if old.revision != source.revision {
            return Err(conflict());
        }
        let input = &draft.config;
        self.guard_mounted_update(&old, input)?;
        let filter = ProviderFilter {
            media_type: self.mounted_domain.ok_or_else(bad)?,
            kind: ProviderKind::Indexer,
        };
        let mut changed = input.name != old.name
            || input.enabled != old.enabled
            || input.priority != old.priority
            || input.resolved_http_timeout_seconds(old.http_timeout_seconds)
                != old.http_timeout_seconds
            || !input.credentials.is_missing()
            || serde_json::to_value(&input.settings).map_err(|_| corrupt())?
                != serde_json::to_value(&old.settings).map_err(|_| corrupt())?;
        if let Some(tags) = tags {
            selection::validate_tags(&tx, filter.media(), tags).await?;
            let mut rows = tx
                .query(
                    "SELECT tag_id FROM provider_scope_tags WHERE provider_id=? AND media_type=?",
                    params![id.as_str(), filter.media()],
                )
                .await?;
            let mut existing = BTreeSet::new();
            while let Some(row) = rows.next().await? {
                existing.insert(row.get::<i64>(0)?);
            }
            changed |= existing != tags.iter().copied().collect();
        }
        if preferences != TransportPreferences::default() {
            let before = TransportPreferences::read(&tx, &id, filter.media()).await?;
            changed |= preferences
                .season_search_maximum_single_episode_age
                .is_some_and(|n| n != before.season_search_maximum_single_episode_age.unwrap_or(0))
                || preferences
                    .remove_completed_downloads
                    .is_some_and(|b| Some(b) != before.remove_completed_downloads)
                || preferences
                    .remove_failed_downloads
                    .is_some_and(|b| Some(b) != before.remove_failed_downloads)
                || preferences
                    .seed
                    .is_some_and(|seed| seed != before.seed.unwrap_or_default());
        }
        if changed {
            self.guard_mounted_write(&tx, &id, false).await?;
        }
        tx.commit().await?;
        Ok(changed)
    }
}
