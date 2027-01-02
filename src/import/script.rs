//! Admission only. A script cannot supply replacement paths or mark a transfer as committed.
use super::*;
use crate::notifications::script;

pub(super) async fn decide(
    c: &Connection,
    operation: &str,
    target: &MediaTarget,
    plan: &Plan,
    path: String,
) -> Result<()> {
    let (prefix, fields, sql): (_, &[&str], _) = match target {
        MediaTarget::Episode(_) => (
            "Sonarr",
            &["Series_Title", "Series_TvdbId", "EpisodeFile_SeasonNumber"],
            "SELECT s.title,CAST(s.tvdb_id AS TEXT),CAST(e.season AS TEXT) FROM series s JOIN episodes e ON s.id=e.series_id WHERE e.id=?",
        ),
        MediaTarget::Movie(_) => (
            "Radarr",
            &["Movie_Title", "Movie_TmdbId", "Movie_Year", "Movie_ImdbId"],
            "SELECT mm.title,CAST(mm.tmdb_id AS TEXT),CAST(mm.year AS TEXT),mm.imdb_id FROM movies m JOIN movie_metadata mm ON mm.id=m.metadata_id WHERE m.id=?",
        ),
    };
    let row = c
        .query(sql, [id(target)])
        .await?
        .next()
        .await?
        .ok_or_else(Error::missing)?;
    let mut env = vec![];
    let mut add = |name: &str, value: String| env.push((format!("{prefix}_{name}"), value));
    for (i, name) in fields.iter().enumerate() {
        add(
            name,
            row.get::<Option<String>>(i as i32)?.unwrap_or_default(),
        );
    }
    add("SourcePath", plan.source.clone());
    add("DestinationPath", plan.destination.clone());
    add("TransferMode", format!("{:?}", plan.mode));
    let (hash, group) =
        receipt_details(c, operation, crate::import_policy::domain(media(target))).await?;
    add(
        "Download_Id",
        plan.download_id.clone().or(hash).unwrap_or_default(),
    );
    let release_group = plan.release_group.clone().or(group).unwrap_or_default();
    match target {
        MediaTarget::Episode(id) => {
            add("Series_Id", plan.owner_id.to_string());
            add("Series_Path", plan.root.clone());
            let row = c.query("SELECT group_concat(id),group_concat(number),group_concat(title,'|'),CAST(count(*) AS TEXT)
                FROM (SELECT id,number,title FROM episodes WHERE id IN (
                    SELECT ?1 UNION SELECT episode_id FROM operation_episodes WHERE operation_id=?2
                    UNION SELECT m.episode_id FROM downloaded_scan_child_episodes m JOIN scan_import_facts f ON f.child_id=m.child_id WHERE f.operation_id=?2
                ) ORDER BY season,number,id)",params![*id,operation]).await?.next().await?.ok_or_else(Error::missing)?;
            for (i, key) in [
                "EpisodeIds",
                "EpisodeNumbers",
                "EpisodeTitles",
                "EpisodeCount",
            ]
            .iter()
            .enumerate()
            {
                add(&format!("EpisodeFile_{key}"), row.get(i as i32)?);
            }
            add("EpisodeFile_ReleaseGroup", release_group);
        }
        MediaTarget::Movie(id) => {
            add("Movie_Id", id.to_string());
            add("Movie_Path", plan.root.clone());
            add("MovieFile_Path", plan.destination.clone());
            add("MovieFile_ReleaseGroup", release_group);
            add(
                "MovieFile_RelativePath",
                plan.destination
                    .strip_prefix(&plan.root)
                    .unwrap_or_default()
                    .trim_start_matches('/')
                    .to_owned(),
            );
        }
    }
    let args = [plan.source.clone(), plan.destination.clone()];
    blocking(move || {
        let allowed = script::allowlist_from_env()
            .map_err(|_| Error::unavailable("script_allowlist_invalid"))?;
        let output = script::run_argv(&path, &args, &env, &allowed).map_err(|e| {
            Error::conflict(
                e.code(),
                "The import script could not approve this transfer",
            )
        })?;
        if output.stdout.len() >= script::MAX_CAPTURE_BYTES {
            return Err(Error::conflict(
                "script_output_invalid",
                "Import script output exceeded the decision limit",
            ));
        }
        for line in output.stdout.lines().map(str::trim) {
            let decision = line
                .strip_prefix("[MoveStatus]")
                .unwrap_or(line)
                .trim()
                .to_ascii_lowercase();
            match decision.as_str() {
                "defer" | "defermove" => {
                    return Err(Error::conflict(
                        "script_import_deferred",
                        "The import script deferred this transfer. Retry when ready",
                    ));
                }
                "reject" | "rejected" => {
                    return Err(Error::conflict(
                        "script_import_rejected",
                        "The import script rejected this transfer",
                    ));
                }
                "import" | "movecomplete" | "renamerequested" => (),
                _ if line.starts_with('[') => {
                    return Err(Error::conflict(
                        "script_output_invalid",
                        "Unsupported import script directive",
                    ));
                }
                _ => (),
            }
        }
        Ok(())
    })
    .await
}

async fn receipt_details(
    c: &Connection,
    operation: &str,
    scope: &str,
) -> Result<(Option<String>, Option<String>)> {
    let receipt = c.query("SELECT r.observed_hash,json_extract(a.provenance_json,'$.comparison_facts.release_group') FROM rss_candidate_imports a JOIN rss_candidates r ON r.id=a.candidate_id WHERE a.operation_id=?1 AND r.media_type=?2
    UNION ALL SELECT r.observed_hash,json_extract(f.comparison_facts_json,'$.release_group') FROM scan_import_facts f JOIN downloaded_scan_commands d ON d.id=f.command_id LEFT JOIN rss_candidates r ON r.id=d.candidate_id AND r.media_type=?2 WHERE f.operation_id=?1 AND d.media_type=?2",
        params![operation,scope]).await?.next().await?;
    Ok(match receipt {
        Some(row) => (row.get::<Option<String>>(0)?, row.get::<Option<String>>(1)?),
        None => (None, None),
    })
}

#[tokio::test]
async fn media_management_script_receipt_facts_follow_operation_and_domain() {
    let db = libsql::Builder::new_local(":memory:")
        .build()
        .await
        .unwrap();
    let c = db.connect().unwrap();
    c.execute_batch(r#"
        CREATE TABLE rss_candidates(id,observed_hash,media_type);
        CREATE TABLE rss_candidate_imports(operation_id,candidate_id,provenance_json);
        CREATE TABLE scan_import_facts(operation_id,command_id,comparison_facts_json);
        CREATE TABLE downloaded_scan_commands(id,candidate_id,media_type);
        INSERT INTO rss_candidates VALUES(1,'tv-id','tv'),(2,'movie-id','movies');
        INSERT INTO rss_candidate_imports VALUES('tracked',1,'{"comparison_facts":{"release_group":"TV"}}');
        INSERT INTO downloaded_scan_commands VALUES(1,2,'movies');
        INSERT INTO scan_import_facts VALUES('scan',1,'{"release_group":"Film"}');
    "#).await.unwrap();
    for (operation, scope, hash, group) in [
        ("tracked", "tv", "tv-id", "TV"),
        ("scan", "movies", "movie-id", "Film"),
    ] {
        assert_eq!(
            receipt_details(&c, operation, scope).await.unwrap(),
            (Some(hash.into()), Some(group.into()))
        );
    }
    for (operation, scope) in [("tracked", "movies"), ("scan", "tv"), ("manual", "tv")] {
        assert_eq!(
            receipt_details(&c, operation, scope).await.unwrap(),
            (None, None)
        );
    }
}
