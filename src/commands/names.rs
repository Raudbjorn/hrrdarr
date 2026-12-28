//! Display names for library targets and providers, joined when a response is read. They follow
//! renames, are null once the record is gone, and never take part in a decision or a stored contract.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, ts_rs::TS)]
pub struct TargetName {
    pub title: String,
    pub year: Option<i64>,
    /// In broadcast order; empty for a movie.
    pub episodes: Vec<EpisodeName>,
}
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize, ts_rs::TS)]
pub struct EpisodeName {
    pub season: i64,
    pub number: i64,
    // Null when only the identity captured by a search outlived its episode.
    pub title: Option<String>,
}

/// SQL for one `TargetName` as JSON. `$movie` is a nullable movie ID; `$episodes` is the
/// comparison applied to an episode ID, such as `=c.requested_episode_id` or `IN (SELECT …)`.
macro_rules! target_name_sql {
    ($movie:literal, $episodes:literal) => {
        concat!(
            "CASE WHEN ", $movie, " IS NOT NULL THEN",
            " (SELECT json_object('title',name_d.title,'year',name_d.year,'episodes',json_array())",
            " FROM movies name_m JOIN movie_metadata name_d ON name_d.id=name_m.metadata_id WHERE name_m.id=", $movie, ")",
            " ELSE (SELECT CASE WHEN count(*)>0 THEN json_object('title',min(name_t.series),'year',min(name_t.year),",
            "'episodes',json_group_array(json_object('season',name_t.season,'number',name_t.number,'title',name_t.title))) END",
            " FROM (SELECT name_s.title AS series,name_s.year,name_e.season,name_e.number,name_e.title",
            " FROM episodes name_e JOIN series name_s ON name_s.id=name_e.series_id WHERE name_e.id ", $episodes,
            " ORDER BY name_e.season,name_e.number) name_t) END"
        )
    };
}
pub(super) use target_name_sql;

pub(super) fn target(row: &libsql::Row, column: i32) -> super::Result<Option<TargetName>> {
    row.get::<Option<String>>(column)?
        .map(|json| serde_json::from_str(&json).map_err(|_| super::bad()))
        .transpose()
}
