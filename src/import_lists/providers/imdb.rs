//! IMDb public list export, which IMDb closed: `https://www.imdb.com/list/{ls...}/export` refuses
//! automated requests, and the feeds on `rss.imdb.com` answer 404. Saved lists can still be read, edited and
//! removed, but never fetched.
use super::*;

/// Why a list that reads IMDb directly can no longer be used.
pub const CLOSED: &str = "IMDb no longer lets other programs read its lists. Titles that were already added stay in the library.";
const MIN_INTERVAL_MINUTES: i64 = 12 * 60;

pub fn implementation() -> Implementation {
    Implementation {
        name: "imdb",
        label: "IMDb list",
        description: "Movies from a public IMDb list (ls id).",
        domains: &[MediaDomain::Movies],
        default_interval_minutes: MIN_INTERVAL_MINUTES,
        min_interval_minutes: MIN_INTERVAL_MINUTES,
        fields: fields,
        discontinued: Some(CLOSED),
    }
}
fn fields() -> Vec<Field> {
    vec![
        field(
            "list_id",
            "List ID",
            FieldKind::Text,
            "Public list id, ls followed by digits (e.g. ls012345678).",
        )
        .required()
        .max_length(32),
    ]
}
