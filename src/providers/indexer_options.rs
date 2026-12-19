//! Per-domain release filters. RSS cadence and movie availability still belong to
//! schedules and the delay policy; changing these filters never enables automation.
use super::*;
use crate::search::{ReleaseDecision, domain, timestamp};

#[derive(Deserialize, Serialize, ts_rs::TS, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct IndexerOptions {
    pub revision: i64,
    pub minimum_age_minutes: i32,
    pub retention_days: i32,
    pub maximum_size_mib: i32,
    pub prefer_indexer_flags: bool,
    pub allow_hardcoded_subs: bool,
    pub whitelisted_hardcoded_subs: String,
}

pub(crate) fn valid_movie_flags(flags: &[u32]) -> bool {
    const FLAGS: [u32; 10] = [1, 2, 4, 8, 16, 32, 128, 256, 512, 2048];
    flags.len() <= FLAGS.len()
        && flags
            .iter()
            .enumerate()
            .all(|(i, n)| FLAGS.contains(n) && !flags[..i].contains(n))
}

impl IndexerOptions {
    pub(crate) fn apply(
        &self,
        media: MediaDomain,
        release: &indexer::Release,
        now: i64,
        decision: &mut ReleaseDecision,
    ) {
        if self.maximum_size_mib > 0
            && release
                .metadata
                .size_bytes
                .is_some_and(|size| size > (self.maximum_size_mib as u64) * 1024 * 1024)
        {
            decision.deny("release_above_maximum_size");
        }
        if release.facts.torrent.is_none()
            && (self.minimum_age_minutes > 0 || self.retention_days > 0)
        {
            if let Some(published) = timestamp(&release.metadata.published_at) {
                let age = now.saturating_sub(published);
                if self.minimum_age_minutes > 0 && age < i64::from(self.minimum_age_minutes) * 60 {
                    decision.deny("release_too_new");
                }
                if self.retention_days > 0 && age / 86400 > i64::from(self.retention_days) {
                    decision.deny("release_beyond_retention");
                }
            } else {
                decision.deny("invalid_publication_date");
            }
        }
        if media == MediaDomain::Movies
            && !self.allow_hardcoded_subs
            && let Some(marker) =
                hardcoded_subs(release.metadata.title.as_deref().unwrap_or_default())
            && !self
                .whitelisted_hardcoded_subs
                .split(',')
                .map(str::trim)
                .any(|s| !s.is_empty() && marker.contains(&s.to_lowercase()))
        {
            decision.deny("hardcoded_subtitles");
        }
    }
}

fn hardcoded_subs(title: &str) -> Option<String> {
    title
        .rsplit(|ch: char| !ch.is_alphanumeric())
        .find_map(|word| {
            if word.eq_ignore_ascii_case("hc") || word.eq_ignore_ascii_case("subbed") {
                return Some("generic hardcoded subs".into());
            }
            let word = word.to_lowercase();
            let prefix = word
                .strip_suffix("subs")
                .or_else(|| word.strip_suffix("sub"))?;
            (!prefix.is_empty()
                && !["soft", "multi", "horrible"]
                    .iter()
                    .any(|suffix| prefix.ends_with(suffix)))
            .then_some(word)
        })
}

pub(crate) async fn read(c: &Connection, media: MediaDomain) -> Result<IndexerOptions> {
    let r = c.query("SELECT revision,minimum_age_minutes,retention_days,maximum_size_mib,prefer_indexer_flags,allow_hardcoded_subs,whitelisted_hardcoded_subs FROM indexer_options WHERE media_type=?",[domain(media)]).await?.next().await?.ok_or_else(corrupt)?;
    Ok(IndexerOptions {
        revision: r.get(0)?,
        minimum_age_minutes: r.get(1)?,
        retention_days: r.get(2)?,
        maximum_size_mib: r.get(3)?,
        prefer_indexer_flags: stored_bool(r.get(4)?)?,
        allow_hardcoded_subs: stored_bool(r.get(5)?)?,
        whitelisted_hardcoded_subs: r.get(6)?,
    })
}

pub(crate) async fn save(
    c: &Connection,
    media: MediaDomain,
    options: &mut IndexerOptions,
) -> Result<()> {
    let whitelist = &options.whitelisted_hardcoded_subs;
    if options.minimum_age_minutes < 0
        || options.retention_days < 0
        || options.maximum_size_mib < 0
        || (media == MediaDomain::Tv
            && (options.prefer_indexer_flags
                || options.allow_hardcoded_subs
                || !whitelist.is_empty()))
        || whitelist.len() > 1024
        || whitelist.chars().any(char::is_control)
        || (!whitelist.is_empty()
            && whitelist
                .split(',')
                .any(|s| s.trim().is_empty() || s.chars().count() > 64))
    {
        return Err(bad());
    }
    if c.execute("UPDATE indexer_options SET revision=revision+1, minimum_age_minutes=?, retention_days=?, maximum_size_mib=?, prefer_indexer_flags=?, allow_hardcoded_subs=?, whitelisted_hardcoded_subs=? WHERE media_type=? AND revision=? AND revision<9223372036854775807",params![options.minimum_age_minutes, options.retention_days, options.maximum_size_mib, i64::from(options.prefer_indexer_flags), i64::from(options.allow_hardcoded_subs), whitelist.as_str(), domain(media), options.revision]).await? != 1 {
        return Err(conflict());
    }
    options.revision += 1;
    Ok(())
}

pub(super) async fn show(
    State(ctx): State<Context>,
    Path(raw): Path<String>,
) -> Result<Json<IndexerOptions>> {
    let media = MediaDomain::parse(&raw).map_err(|_| bad())?;
    let c = ctx.db.connect().await.map_err(|_| corrupt())?;
    Ok(Json(read(&c, media).await?))
}

pub(super) async fn update(
    State(ctx): State<Context>,
    Path(raw): Path<String>,
    input: std::result::Result<Json<IndexerOptions>, JsonRejection>,
) -> Result<Json<IndexerOptions>> {
    let media = MediaDomain::parse(&raw).map_err(|_| bad())?;
    let Json(mut options) = input.map_err(|_| bad())?;
    let c = ctx.db.connect().await.map_err(|_| corrupt())?;
    save(&c, media, &mut options).await?;
    Ok(Json(options))
}
