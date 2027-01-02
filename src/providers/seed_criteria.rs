//! Seeding limits an application sets for one torrent indexer.
use super::*;

pub(crate) const MAX_RATIO: f64 = 9998.0;
pub(crate) const MAX_MINUTES: i64 = 525_600;

#[derive(Default, Clone, Copy, Debug, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub struct SeedCriteria {
    #[serde(default, skip_serializing_if = "Option::is_none", alias = "seedRatio")]
    #[ts(optional = nullable)]
    pub ratio: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none", alias = "seedTime")]
    #[ts(optional = nullable)]
    pub minutes: Option<i64>,
    /// Use the season pack limits for season packs (TV only).
    #[serde(
        default,
        skip_serializing_if = "std::ops::Not::not",
        alias = "seasonPackSeedGoal"
    )]
    #[ts(as = "Option<bool>", optional)]
    pub pack_goal: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        alias = "seasonPackSeedRatio"
    )]
    #[ts(optional = nullable)]
    pub pack_ratio: Option<f64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        alias = "seasonPackSeedTime"
    )]
    #[ts(optional = nullable)]
    pub pack_minutes: Option<i64>,
}

/// Limits for one torrent.
#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub(crate) struct SeedLimits {
    pub ratio: Option<f64>,
    pub minutes: Option<i64>,
}

impl SeedCriteria {
    pub(crate) fn validate(self, tv_capable: bool) -> Result<()> {
        let valid_ratio = |v: f64| v.is_finite() && v > 0.0 && v <= MAX_RATIO;
        let valid_minutes = |v: i64| (1..=MAX_MINUTES).contains(&v);
        if self.ratio.is_some_and(|v| !valid_ratio(v))
            || self.minutes.is_some_and(|v| !valid_minutes(v))
            || self.pack_ratio.is_some_and(|v| !valid_ratio(v))
            || self.pack_minutes.is_some_and(|v| !valid_minutes(v))
            || (!tv_capable
                && (self.pack_goal || self.pack_ratio.is_some() || self.pack_minutes.is_some()))
        {
            return Err(bad());
        }
        Ok(())
    }

    pub(crate) fn for_domain(self, domain: MediaDomain) -> Self {
        match domain {
            MediaDomain::Tv => self,
            MediaDomain::Movies => Self {
                ratio: self.ratio,
                minutes: self.minutes,
                pack_goal: false,
                pack_ratio: None,
                pack_minutes: None,
            },
        }
    }

    pub(crate) async fn read(c: &Connection, id: &str, media: &str) -> Result<Self> {
        let row = c
            .query(
                "SELECT ratio,minutes,pack_goal,pack_ratio,pack_minutes FROM indexer_seed_criteria WHERE provider_id=? AND media_type=?",
                params![id, media],
            )
            .await?
            .next()
            .await?;
        Ok(match row {
            Some(row) => Self {
                ratio: row.get(0)?,
                minutes: row.get(1)?,
                pack_goal: stored_bool(row.get(2)?)?,
                pack_ratio: row.get(3)?,
                pack_minutes: row.get(4)?,
            },
            None => Self::default(),
        })
    }

    pub(crate) async fn store(self, c: &Connection, id: &str, media: &str) -> Result<()> {
        c.execute(
            "DELETE FROM indexer_seed_criteria WHERE provider_id=? AND media_type=?",
            params![id, media],
        )
        .await?;
        if self != Self::default() {
            // The selection keeps a scope that this edit removed from failing the write.
            c.execute(
                "INSERT INTO indexer_seed_criteria(provider_id,media_type,ratio,minutes,pack_goal,pack_ratio,pack_minutes)
                 SELECT provider_id,media_type,?,?,?,?,? FROM provider_scopes WHERE provider_id=? AND media_type=?",
                params![self.ratio,self.minutes,i64::from(self.pack_goal),self.pack_ratio,self.pack_minutes,id,media],
            )
            .await?;
        }
        Ok(())
    }

    pub(crate) fn limits(self, season_pack: bool) -> SeedLimits {
        if season_pack && self.pack_goal {
            SeedLimits {
                ratio: self.pack_ratio,
                minutes: self.pack_minutes,
            }
        } else {
            SeedLimits {
                ratio: self.ratio,
                minutes: self.minutes,
            }
        }
    }
}

impl SeedLimits {
    /// Raise what the release asks for to these limits, as far as the client can apply them. A
    /// limit the client has no setting for is left out: unlike a tracker's own minimum, it must
    /// not make the grab fail.
    pub(super) fn apply(self, settings: &ProviderSettings, options: &mut qbittorrent::QbitOptions) {
        let (ratio, minutes) = match settings {
            // Blackhole writes files only; Flood v4.9.5 strict add schemas and Hadouken
            // webui.addTorrent expose no per-torrent seed-limit fields.
            ProviderSettings::TorrentBlackhole { .. }
            | ProviderSettings::Flood { .. }
            | ProviderSettings::Hadouken { .. } => (false, false),
            ProviderSettings::Freebox { .. } => (true, false),
            // Support depends on the API version, which is known only once connected.
            ProviderSettings::Qbittorrent { .. } => {
                options.preferred_ratio = self.ratio;
                options.preferred_minutes = self.minutes;
                return;
            }
            _ => (true, true),
        };
        options.ratio_limit = raised(options.ratio_limit, self.ratio.filter(|_| ratio));
        options.seeding_minutes = raised(options.seeding_minutes, self.minutes.filter(|_| minutes));
    }
}

/// The higher of two optional limits.
pub(super) fn raised<T: PartialOrd>(release: Option<T>, own: Option<T>) -> Option<T> {
    match (release, own) {
        (Some(release), Some(own)) => Some(if own > release { own } else { release }),
        (release, own) => release.or(own),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_never_undercut_the_tracker_or_block_a_client() {
        let criteria = SeedCriteria {
            ratio: Some(1.5),
            minutes: Some(60),
            pack_goal: true,
            pack_ratio: None,
            pack_minutes: Some(600),
        };
        let settings = |implementation: &str| -> ProviderSettings {
            let scope = if matches!(implementation, "deluge" | "hadouken" | "flood") {
                serde_json::json!({"category":"tv"})
            } else if implementation == "torrentblackhole" {
                return serde_json::from_value(serde_json::json!({"implementation":implementation,
                    "handoff_folder":"/a","watch_folder":"/b","save_magnet_files":true,
                    "tv":{"category":"tv"},"movies":null}))
                .unwrap();
            } else {
                serde_json::json!({"category":"tv","imported_category":null,"recent_priority":0,"older_priority":0})
            };
            serde_json::from_value(serde_json::json!({"implementation":implementation,
                "endpoint":"http://127.0.0.1:1","tv":scope,"movies":null}))
            .unwrap()
        };
        let merged = |implementation: &str, pack: bool, ratio, minutes| {
            let mut options = qbittorrent::QbitOptions {
                ratio_limit: ratio,
                seeding_minutes: minutes,
                ..Default::default()
            };
            criteria
                .limits(pack)
                .apply(&settings(implementation), &mut options);
            (options.ratio_limit, options.seeding_minutes)
        };
        assert_eq!(merged("deluge", false, None, None), (Some(1.5), Some(60)));
        assert_eq!(
            merged("deluge", false, Some(2.0), Some(30)),
            (Some(2.0), Some(60))
        );
        assert_eq!(merged("deluge", true, None, None), (None, Some(600)));
        // qBittorrent decides after it has read the API version.
        assert_eq!(merged("qbittorrent", false, None, None), (None, None));
        assert_eq!(merged("torrentblackhole", false, None, None), (None, None));
        assert_eq!(merged("flood", false, None, None), (None, None));
        assert_eq!(
            merged("flood", false, Some(2.0), Some(30)),
            (Some(2.0), Some(30))
        );
        assert_eq!(merged("hadouken", false, None, None), (None, None));
        assert_eq!(
            merged("hadouken", false, Some(2.0), Some(30)),
            (Some(2.0), Some(30))
        );
    }
}
