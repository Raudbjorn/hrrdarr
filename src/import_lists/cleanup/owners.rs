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

/// One granted, current policy as the generation sees it.
#[derive(Serialize)]
pub(super) struct Policy {
    pub request: CleanupRequest,
    pub grant_id: String,
    pub confirmations: BTreeSet<CleanupConfirmation>,
}
impl Policy {
    /// Whether this policy, granted on `list`, acts on an owner added by `source`.
    pub fn votes_for(&self, source: Option<&str>, list: &str) -> bool {
        self.request.scope == CleanupScope::WholeLibrary || source == Some(list)
    }
    fn confirmed(&self, c: CleanupConfirmation) -> bool {
        self.confirmations.contains(&c)
    }
}

/// Granted policies of enabled lists whose grant still matches the list revision.
pub(super) async fn policies(
    c: &Connection,
    d: MediaDomain,
    except: Option<&str>,
) -> Result<BTreeMap<String, Policy>> {
    let mut rows=c.query("SELECT p.list_id,p.mode,p.scope,p.tag_id,p.grant_id,p.confirmations FROM list_cleanup_policies p JOIN import_lists l ON l.id=p.list_id
        WHERE p.media_type=? AND l.enabled=1 AND p.revision=l.revision AND p.list_id IS NOT ? ORDER BY p.list_id",params![domain_name(d),except]).await?;
    let mut all = BTreeMap::new();
    while let Some(row) = rows.next().await? {
        all.insert(
            row.get::<String>(0)?,
            Policy {
                request: decode(row.get(1)?, row.get(2)?, row.get(3)?)?,
                grant_id: row.get(4)?,
                confirmations: confirmations(&row.get::<String>(5)?)?.into_iter().collect(),
            },
        );
    }
    Ok(all)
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
    // An unclaimed file removal whose owner is listed again is no longer wanted.
    let listed = serde_json::to_string(present).map_err(|_| stale())?;
    c.execute("UPDATE list_cleanup_effects SET result='cancelled',reason='present_again',updated_at=?3
        WHERE media_type=?1 AND result='admitted' AND external_id IN (SELECT value FROM json_each(?2))",params![media,listed,now()]).await?;
    let policies = policies(c, d, None).await?;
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
    // Every policy that would act on an eligible owner. A complete wipe needs all of them.
    let mut acting: BTreeMap<&str, &Policy> = BTreeMap::new();
    let mut skipped = false;
    for candidate in &all {
        if present.contains(&candidate.owner.external_id) {
            continue;
        }
        let votes: Vec<_> = policies
            .iter()
            .filter(|(list, p)| p.votes_for(candidate.source.as_deref(), list))
            .collect();
        let Some(&(list, policy)) = votes.first() else {
            continue;
        };
        if votes.iter().any(|(_, other)| {
            other.request.mode != policy.request.mode
                || other.request.tag_id != policy.request.tag_id
        }) {
            // Policies that disagree never pick a winner. Every voter must have confirmed that
            // such owners are left alone; otherwise the whole domain waits.
            if !votes
                .iter()
                .all(|(_, p)| p.confirmed(CleanupConfirmation::ConflictingPolicies))
            {
                return status(c, media, "conflicting_policies").await;
            }
            skipped = true;
            continue;
        }
        if policy.request.mode != CleanupMode::Log {
            // Voters agree on the mode, so every one of them acts.
            acting.extend(votes.iter().map(|(l, p)| (l.as_str(), *p)));
        }
        eligible.push((candidate, list, policy));
    }
    // Log policies never act, so they neither trigger nor confirm a wipe.
    if !all.is_empty()
        && eligible.len() == all.len()
        && !acting.is_empty()
        && !acting
            .values()
            .all(|policy| policy.confirmed(CleanupConfirmation::CompleteWipe))
    {
        return status(c, media, "complete_wipe_confirmation_required").await;
    }
    if skipped {
        status(c, media, "conflicting_owners_skipped").await?;
    }
    // File removal is admitted here and run by the worker outside this transaction. The bin
    // decides how files leave; changing its path revokes every grant.
    let file_mode = if scalar(
        c,
        "SELECT count(*) FROM recycle_bin_settings WHERE media_type=? AND path IS NOT NULL",
        [media],
    )
    .await?
        == 1
    {
        "recycle"
    } else {
        "permanent"
    };
    for (candidate, list, policy) in eligible {
        let owner = candidate.owner.id;
        let key = digest(&(candidate, &policy.request, list))?;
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
            ON CONFLICT(media_type,owner_id) DO UPDATE SET digest=excluded.digest,epoch=excluded.epoch,generation=excluded.generation,applied=excluded.applied",params![media,owner,key.clone(),epoch,generation,applied]).await?;
        if applied != 0 || !stable {
            continue;
        }
        if policy.request.mode == CleanupMode::RemoveDeleteFiles {
            c.execute("INSERT INTO list_cleanup_effects(media_type,generation,owner_id,external_id,list_id,mode,result,grant_id,epoch,digest,file_mode,updated_at)
                VALUES(?,?,?,?,?,'remove_delete_files','admitted',?,?,?,?,?)",
                params![media,generation,owner,candidate.owner.external_id,list.clone(),policy.grant_id.clone(),epoch,key,file_mode,now()]).await?;
            c.execute(
                "UPDATE list_cleanup_candidates SET applied=1 WHERE media_type=? AND owner_id=?",
                params![media, owner],
            )
            .await?;
            println!(
                "event=list_cleanup_removal_admitted media={media} generation={generation} owner_id={owner} file_mode={file_mode}"
            );
            continue;
        }
        // No transaction boundary separates the second union, comparison
        // against the first owner's identity and claim of this exact effect.
        c.execute("INSERT INTO list_cleanup_effects(media_type,generation,owner_id,external_id,list_id,mode,result) VALUES(?,?,?,?,?,?,'claimed')",
            params![media,generation,owner,candidate.owner.external_id,list.clone(),wire(&policy.request.mode)?]).await?;
        c.execute("SAVEPOINT list_cleanup_owner", ()).await?;
        let success = apply(c, d, owner, generation, &policy.request).await;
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
    c.execute("DELETE FROM list_cleanup_effects WHERE media_type=? AND generation<? AND provenance_json IS NULL AND result NOT IN ('admitted','running')",params![media,generation-32]).await?;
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
