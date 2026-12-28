//! `seedCriteria.*` fields of torrent indexers. Prowlarr sets them on every sync and compares
//! what it reads back, so stored values are returned exactly.
use super::*;
use crate::providers::{MAX_MINUTES, MAX_RATIO, SeedCriteria};
use std::collections::BTreeMap;

const RATIO: &str = "seedCriteria.seedRatio";
const MINUTES: &str = "seedCriteria.seedTime";
const PACK_GOAL: &str = "seedCriteria.seasonPackSeedGoal";
const PACK_RATIO: &str = "seedCriteria.seasonPackSeedRatio";
const PACK_MINUTES: &str = "seedCriteria.seasonPackSeedTime";

pub(super) fn show(row: &mut Value, seed: &SeedCriteria) -> Result<()> {
    for field in row["fields"].as_array_mut().ok_or_else(unavailable)? {
        let value = match field["name"].as_str().unwrap_or_default() {
            RATIO => json!(seed.ratio),
            MINUTES => json!(seed.minutes),
            PACK_GOAL => json!(i64::from(seed.pack_goal)),
            PACK_RATIO => json!(seed.pack_ratio),
            PACK_MINUTES => json!(seed.pack_minutes),
            _ => continue,
        };
        field["value"] = value;
    }
    Ok(())
}

/// Take the seed fields out of a body. A field that is not sent keeps its stored value; `null`
/// clears it. The result is `None` when the body has none of them.
pub(in crate::v3) fn read(
    fields: &mut BTreeMap<String, Value>,
    stored: SeedCriteria,
) -> Result<Option<SeedCriteria>> {
    fn refuse(key: &'static str, message: String) -> Failure {
        Failure::because(StatusCode::BAD_REQUEST, "invalid_field", message, Some(key))
    }
    let mut out = stored;
    let mut sent = false;
    // Forms send numbers as text and an empty text for no value.
    let mut number = |key: &'static str, max: f64| -> Result<Option<Option<f64>>> {
        let Some(value) = fields.remove(key) else {
            return Ok(None);
        };
        sent = true;
        let number = match &value {
            Value::Null => return Ok(Some(None)),
            Value::String(text) if text.trim().is_empty() => return Ok(Some(None)),
            Value::String(text) => text.trim().parse().ok(),
            value => value.as_f64(),
        };
        number
            .filter(|n| *n > 0.0 && *n <= max)
            .map(|n| Some(Some(n)))
            .ok_or_else(|| {
                refuse(
                    key,
                    format!("Expected a number above 0 and at most {max}, or nothing"),
                )
            })
    };
    if let Some(ratio) = number(RATIO, MAX_RATIO)? {
        out.ratio = ratio;
    }
    if let Some(ratio) = number(PACK_RATIO, MAX_RATIO)? {
        out.pack_ratio = ratio;
    }
    for (key, slot) in [
        (MINUTES, &mut out.minutes),
        (PACK_MINUTES, &mut out.pack_minutes),
    ] {
        if let Some(minutes) = number(key, MAX_MINUTES as f64)? {
            if minutes.is_some_and(|n| n.fract() != 0.0) {
                return Err(refuse(key, "Expected whole minutes".into()));
            }
            *slot = minutes.map(|n| n as i64);
        }
    }
    if let Some(goal) = fields.remove(PACK_GOAL) {
        sent = true;
        out.pack_goal = match goal.as_i64().or_else(|| goal.as_str()?.parse().ok()) {
            Some(0) => false,
            Some(1) => true,
            _ => return Err(refuse(PACK_GOAL, "Expected 0 or 1".into())),
        };
    }
    Ok(sent.then_some(out))
}
