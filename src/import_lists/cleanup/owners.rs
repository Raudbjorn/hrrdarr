use super::*;

#[derive(Serialize)]
pub(super) struct Candidate {
    pub owner: CleanupOwner,
    pub source: Option<String>,
    addition: Option<i64>,
    monitored: bool,
    metadata_id: Option<i64>,
    tags: Vec<i64>,
    file_ids: Vec<i64>,
}

pub(super) async fn inventory(c: &Connection, d: MediaDomain) -> Result<Vec<Candidate>> {
    let (sql, files) = if d == MediaDomain::Tv {
        (
            "SELECT s.id,s.tvdb_id,s.title,s.path,s.monitored,a.list_id,a.id,NULL FROM series s LEFT JOIN import_list_additions a ON a.series_id=s.id AND a.external_id=s.tvdb_id",
            "SELECT id,path FROM episode_files WHERE series_id=? ORDER BY id LIMIT 501",
        )
    } else {
        (
            "SELECT m.id,t.tmdb_id,t.title,m.path,m.monitored,a.list_id,a.id,t.id FROM movies m JOIN movie_metadata t ON m.metadata_id=t.id LEFT JOIN import_list_additions a ON a.movie_id=m.id AND a.external_id=t.tmdb_id",
            "SELECT id,path FROM movie_files WHERE movie_id=? ORDER BY id LIMIT 501",
        )
    };
    let mut rows = c
        .query(&format!("{sql} ORDER BY 1 LIMIT {}", MAX_OWNERS + 1), ())
        .await?;
    let mut all = Vec::new();
    let mut bytes = 0;
    while let Some(row) = rows.next().await? {
        if all.len() >= MAX_OWNERS {
            return Err(stale());
        }
        let id = row.get(0)?;
        let mut candidate = Candidate {
            owner: CleanupOwner {
                id,
                external_id: row.get::<Option<i64>>(1)?.ok_or_else(stale)?,
                title: row.get(2)?,
                path: row.get(3)?,
                files: vec![],
                file_effect: "keep".into(),
                reason: String::new(),
            },
            monitored: row.get::<i64>(4)? != 0,
            source: row.get(5)?,
            addition: row.get(6)?,
            metadata_id: row.get(7)?,
            tags: crate::tags::assigned(c, d, id).await.map_err(|_| stale())?,
            file_ids: vec![],
        };
        let mut paths = c.query(files, [id]).await?;
        while let Some(file) = paths.next().await? {
            if candidate.file_ids.len() >= MAX_OWNERS {
                return Err(stale());
            }
            candidate.file_ids.push(file.get(0)?);
            candidate.owner.files.push(file.get(1)?);
        }
        bytes += serde_json::to_vec(&candidate).map_err(|_| stale())?.len();
        if bytes > MAX_PREVIEW_BYTES {
            return Err(stale());
        }
        all.push(candidate);
    }
    Ok(all)
}

async fn status(c: &Connection, media: &str, reason: &str) -> Result<()> {
    c.execute(
        "UPDATE list_cleanup_domains SET reason=? WHERE media_type=?",
        params![reason, media],
    )
    .await?;
    Ok(())
}

pub(super) async fn assess(
    c: &Connection,
    d: MediaDomain,
    epoch: i64,
    generation: i64,
    present: &BTreeSet<i64>,
) -> Result<()> {
    let media = domain_name(d);
    let mut rows=c.query("SELECT p.list_id,p.mode,p.scope,p.tag_id FROM list_cleanup_policies p JOIN import_lists l ON l.id=p.list_id
        WHERE p.media_type=? AND l.enabled=1 AND p.revision=l.revision ORDER BY p.list_id",[media]).await?;
    let mut policies = BTreeMap::new();
    while let Some(row) = rows.next().await? {
        policies.insert(
            row.get::<String>(0)?,
            decode(row.get(1)?, row.get(2)?, row.get(3)?)?,
        );
    }
    drop(rows);
    if policies.is_empty() {
        return Ok(());
    }
    if scalar(
        c,
        "SELECT count(*) FROM administrator WHERE singleton=1 AND password_hash IS NOT NULL",
        (),
    )
    .await?
        != 1
    {
        return status(c, media, "operator_required").await;
    }
    let all = match inventory(c, d).await {
        Ok(all) => all,
        Err(e) if e.status == StatusCode::CONFLICT => {
            return status(c, media, "owner_inventory_incomplete").await;
        }
        Err(e) => return Err(e),
    };
    let mut eligible = Vec::new();
    for candidate in &all {
        if present.contains(&candidate.owner.external_id) {
            continue;
        }
        let mut votes = policies.iter().filter(|(list, p)| {
            p.scope == CleanupScope::WholeLibrary || candidate.source.as_ref() == Some(*list)
        });
        let Some((list, policy)) = votes.next() else {
            continue;
        };
        if votes.any(|(_, other)| other.mode != policy.mode || other.tag_id != policy.tag_id) {
            return status(c, media, "conflicting_policies").await;
        }
        eligible.push((candidate, list, policy));
    }
    if !all.is_empty()
        && eligible.len() == all.len()
        && eligible
            .iter()
            .any(|(_, _, policy)| policy.mode != CleanupMode::Log)
    {
        return status(c, media, "whole_library_confirmation_required").await;
    }
    for (candidate, list, policy) in eligible {
        let owner = candidate.owner.id;
        let key = digest(&(candidate, policy, list))?;
        let previous=c.query("SELECT digest,applied FROM list_cleanup_candidates WHERE media_type=? AND owner_id=? AND epoch=? AND generation=?",params![media,owner,epoch,generation-1]).await?.next().await?;
        let applied = previous
            .as_ref()
            .map(|r| r.get::<i64>(1))
            .transpose()?
            .unwrap_or(0);
        let stable = previous
            .as_ref()
            .map(|r| r.get::<String>(0))
            .transpose()?
            .as_ref()
            == Some(&key);
        c.execute("INSERT INTO list_cleanup_candidates(media_type,owner_id,digest,epoch,generation,applied) VALUES(?,?,?,?,?,?)
            ON CONFLICT(media_type,owner_id) DO UPDATE SET digest=excluded.digest,epoch=excluded.epoch,generation=excluded.generation,applied=excluded.applied",params![media,owner,key,epoch,generation,applied]).await?;
        if applied != 0 || !stable {
            continue;
        }
        // No transaction boundary separates the second union, comparison
        // against the first owner's identity and claim of this exact effect.
        c.execute("INSERT INTO list_cleanup_effects(media_type,generation,owner_id,external_id,list_id,mode,result) VALUES(?,?,?,?,?,?,'claimed')",
            params![media,generation,owner,candidate.owner.external_id,list.clone(),wire(&policy.mode)?]).await?;
        c.execute("SAVEPOINT list_cleanup_owner", ()).await?;
        let success = apply(c, d, owner, generation, policy).await;
        if !success {
            c.execute("ROLLBACK TO list_cleanup_owner", ()).await?;
            status(c, media, "owner_blocked").await?;
        }
        c.execute("RELEASE list_cleanup_owner", ()).await?;
        c.execute("UPDATE list_cleanup_effects SET result=? WHERE media_type=? AND generation=? AND owner_id=?",params![if success{"applied"}else{"blocked"},media,generation,owner]).await?;
        if success {
            c.execute(
                "UPDATE list_cleanup_candidates SET applied=1 WHERE media_type=? AND owner_id=?",
                params![media, owner],
            )
            .await?;
        }
    }
    c.execute(
        "DELETE FROM list_cleanup_candidates WHERE media_type=? AND generation<?",
        params![media, generation],
    )
    .await?;
    c.execute("DELETE FROM list_cleanup_effects WHERE media_type=? AND generation<? AND provenance_json IS NULL",params![media,generation-32]).await?;
    Ok(())
}

async fn apply(
    c: &Connection,
    d: MediaDomain,
    id: i64,
    generation: i64,
    policy: &CleanupRequest,
) -> bool {
    match policy.mode {
        CleanupMode::Log => true,
        CleanupMode::Unmonitor => matches!(
            c.execute(
                &format!("UPDATE {} SET monitored=0 WHERE id=?", d.table()),
                [id]
            )
            .await,
            Ok(1)
        ),
        CleanupMode::Tag if d == MediaDomain::Tv => {
            let Some(tag) = policy.tag_id else {
                return false;
            };
            crate::tags::assign(
                c,
                d,
                id,
                &crate::tags::Assignment {
                    mode: crate::tags::Mode::Add,
                    ids: vec![tag],
                },
                true,
            )
            .await
            .is_ok()
        }
        CleanupMode::RemoveKeepFiles if d == MediaDomain::Movies => {
            crate::library::retire_list_movie(c, id, generation)
                .await
                .is_ok()
        }
        _ => false,
    }
}
