use super::*;
use crate::import::{OwnedImport, prepare_owned};

#[test]
fn interrupted_failure_recording_keeps_only_uncertain_operations_latched() {
    let interrupted = Uuid::new_v4().to_string();
    drop(UnrecordedFailure(Some(&interrupted)));
    for _ in 0..=MAX_FAILED_OWNED {
        let op = Uuid::new_v4().to_string();
        UnrecordedFailure(Some(&op)).recorded();
        assert!(!failed_owned(&op).unwrap());
    }
    assert!(failed_owned(&interrupted).unwrap());
    FAILED_OWNED.lock().unwrap().remove(&interrupted);
}

pub(super) async fn fixture(
    dir: &Scratch,
    db: &Arc<Database>,
    movie: bool,
    shared: bool,
) -> OwnedImport {
    dir.setup(db).await;
    let c = db.connect().await.unwrap();
    // Any (-1) keeps this fixture language-unrestricted; Original (-2) requires audio matching.
    c.execute_batch("UPDATE episodes SET runtime=45; UPDATE movie_metadata SET year=2020,runtime=100; INSERT INTO quality_profiles VALUES(1,'tv','HD'),(2,'movies','HD'); INSERT INTO quality_profile_items(profile_id,media_type,quality_id,position,allowed)VALUES(1,'tv',1,0,1),(1,'tv',3,1,1),(2,'movies',1,0,1),(2,'movies',3,1,1); INSERT INTO quality_profile_policies(profile_id,media_type,upgrade_allowed,cutoff_quality_id,min_format_score,cutoff_format_score,min_upgrade_format_score,language_id)VALUES(1,'tv',1,3,0,0,1,NULL),(2,'movies',1,3,0,0,1,-1); INSERT INTO library_settings(media_type,series_id,quality_profile_id,series_type,use_scene_numbering)VALUES('tv',1,1,'standard',0); INSERT INTO library_settings(media_type,movie_id,quality_profile_id,minimum_availability)VALUES('movies',1,2,'released'); UPDATE quality_definitions SET min_size=0,max_size=NULL WHERE quality_id=3;").await.unwrap();
    let domain = if movie { "movies" } else { "tv" };
    let client = Uuid::new_v4().to_string();
    let indexer = Uuid::new_v4().to_string();
    let command = Uuid::new_v4().to_string();
    c.execute("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint)VALUES(?,'qbittorrent','Client',1,1,1,1,'http://fixture.invalid')",[client.clone()]).await.unwrap();
    c.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority,initial_state,content_layout,sequential_order,first_last_first,add_tags)VALUES(?,'qbittorrent',?,?,0,0,'started','default',0,0,0)",params![client.clone(),domain,domain]).await.unwrap();
    c.execute("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint)VALUES(?,'torznab','Indexer',1,1,1,1,'http://fixture.invalid')",[indexer.clone()]).await.unwrap();
    c.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,categories,anime_categories,anime_standard_format_search,remove_year)VALUES(?,'torznab',?,'[5000]','[]',?,?)",params![indexer.clone(),domain,(!movie).then_some(0),movie.then_some(0)]).await.unwrap();
    c.execute("INSERT INTO rss_commands(id,name,media_type,indexer_id,indexer_revision,client_id,client_revision,next_attempt_at,created_at)VALUES(?,'rss_sync',?,?,1,?,1,100,100)",params![command,domain,indexer,client.clone()]).await.unwrap();
    // Migration 0041 adds inheritance; this recovery fixture intentionally owns
    // explicit-on copy authority at revision 1, rather than inheriting a default.
    c.execute(
        "INSERT INTO download_processing_policies(provider_id,media_type,provider_revision,revision,enabled,mode,mode_override,enabled_override) VALUES(?,?,1,1,1,'copy','copy',1)",
        params![client, domain],
    )
    .await
    .unwrap();
    // SameEpisodesImportSpecification rejects automatic single-episode replacement of a shared
    // multi-episode file; when `shared` is true this fixture sets `import_anyway=1` so tests can
    // exercise owned::retire's `shared_retained` safety fallback under an explicit waiver.
    let input = fixture_at_with_waiver(dir, &c, movie, 1, !movie && shared).await;
    if !movie {
        if shared {
            c.execute("INSERT INTO episodes(id,series_id,season,number,title,episode_file_id)VALUES(2,1,1,2,'Second',1)",()).await.unwrap();
        }
        c.execute(
            "INSERT INTO episode_files(id,series_id,path)VALUES(99,1,?)",
            [dir.path("tv/unassociated.mkv")],
        )
        .await
        .unwrap();
    }
    input
}

/// Add a distinct target and observed receipt to the same fixture command and policy.
pub(super) async fn fixture_at(dir: &Scratch, c: &Connection, movie: bool, id: i64) -> OwnedImport {
    fixture_at_with_waiver(dir, c, movie, id, false).await
}

async fn fixture_at_with_waiver(
    dir: &Scratch,
    c: &Connection,
    movie: bool,
    id: i64,
    import_anyway: bool,
) -> OwnedImport {
    let domain = if movie { "movies" } else { "tv" };
    let suffix = if id == 1 {
        String::new()
    } else {
        format!("-{id}")
    };
    let root = dir.path(&format!("{domain}{suffix}"));
    let downloads = dir.path(&format!("downloads{suffix}"));
    if id != 1 {
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(&downloads).unwrap();
        if movie {
            c.execute(
                "INSERT INTO movie_metadata(id,title,year,runtime) VALUES(?,'Movie',2020,100)",
                [id],
            )
            .await
            .unwrap();
            c.execute(
                "INSERT INTO movies(id,metadata_id,path) VALUES(?1,?1,?2)",
                params![id, root.clone()],
            )
            .await
            .unwrap();
            c.execute("INSERT INTO library_settings(media_type,movie_id,quality_profile_id,minimum_availability) VALUES('movies',?,2,'released')", [id]).await.unwrap();
        } else {
            c.execute(
                "INSERT INTO series(id,title,path) VALUES(?,'TV',?)",
                params![id, root.clone()],
            )
            .await
            .unwrap();
            c.execute("INSERT INTO seasons(series_id,number) VALUES(?,1)", [id])
                .await
                .unwrap();
            c.execute("INSERT INTO episodes(id,series_id,season,number,title,runtime) VALUES(?1,?1,1,1,'Episode',45)", [id]).await.unwrap();
            c.execute("INSERT INTO library_settings(media_type,series_id,quality_profile_id,series_type,use_scene_numbering) VALUES('tv',?,1,'standard',0)", [id]).await.unwrap();
        }
    }
    let basename = if movie {
        "Movie.2020.1080p.WEB-DL.mkv"
    } else {
        "TV.S01E01.1080p.WEB-DL.mkv"
    };
    let source = format!("{downloads}/{basename}");
    let destination = format!("{root}/{basename}");
    std::fs::write(&source, b"new-media-content").unwrap();
    let oldpath = format!("{root}/old.mkv");
    std::fs::write(&oldpath, b"original-media").unwrap();
    if movie {
        c.execute(
            "INSERT INTO movie_files(id,movie_id,path,edition)VALUES(?1,?1,?2,'Old edition')",
            params![id, oldpath],
        )
        .await
        .unwrap();
        c.execute("INSERT INTO file_metadata(media_type,movie_file_id,quality_id,size)VALUES('movies',?,1,14)",[id]).await.unwrap();
    } else {
        c.execute(
            "INSERT INTO episode_files(id,series_id,path)VALUES(?1,?1,?2)",
            params![id, oldpath],
        )
        .await
        .unwrap();
        c.execute("UPDATE episodes SET episode_file_id=?1 WHERE id=?1", [id])
            .await
            .unwrap();
        c.execute("INSERT INTO file_metadata(media_type,episode_file_id,quality_id,size)VALUES('tv',?,1,14)",[id]).await.unwrap();
    }
    let candidate = Uuid::new_v4().to_string();
    let hash = format!("{id:040x}");
    c.execute(
        "INSERT INTO rss_candidates(id,command_id,media_type,indexer_id,indexer_revision,client_id,client_revision,fingerprint,title,private_payload,series_id,movie_id,status,decision_reasons_json,created_at,updated_at)
         SELECT ?,id,media_type,indexer_id,indexer_revision,client_id,client_revision,?,'Release',?,?,?,'pending','[]',100,100
         FROM rss_commands WHERE media_type=?",
        params![candidate.clone(),format!("{id:064x}"),vec![1u8;29],(!movie).then_some(id),movie.then_some(id),domain],
    ).await.unwrap();
    if !movie {
        c.execute(
            "INSERT INTO rss_candidate_episodes VALUES(?1,?2,?2)",
            params![candidate.clone(), id],
        )
        .await
        .unwrap();
    }
    let identity = serde_json::json!({"version":1,"target":{"media_type":if movie{"movie"}else{"episode"},"id":id},"hashes":[hash],"settings_fingerprint":"b".repeat(64),"payload_sha256":"c".repeat(64)});
    c.execute(
        "UPDATE rss_candidates SET status='prepared',submission_identity_json=? WHERE id=?",
        params![identity.to_string(), candidate.clone()],
    )
    .await
    .unwrap();
    c.execute(
        "INSERT INTO rss_hash_claims SELECT client_id,?,id FROM rss_candidates WHERE id=?",
        params![hash.clone(), candidate.clone()],
    )
    .await
    .unwrap();
    // Freeze actual provider facts at submission; renamed filenames cannot reconstruct these flags.
    let mut evidence = crate::custom_formats::parsed(
        basename.trim_end_matches(".mkv"),
        &crate::search::parser::parse(basename.trim_end_matches(".mkv"), !movie).unwrap(),
        !movie,
        Some(17),
    );
    evidence.languages = Some(vec![1]);
    evidence.indexer_flags = Some(1);
    evidence.release_group = Some("GROUP".into());
    c.execute(
        "UPDATE rss_candidates SET status='submitting',private_payload=NULL,comparison_facts_json=? WHERE id=?",
        params![serde_json::to_string(&evidence).unwrap(),candidate.clone()],
    )
    .await
    .unwrap();
    c.execute(
        "UPDATE rss_candidates SET status='observed',observed_hash=? WHERE id=?",
        params![hash, candidate.clone()],
    )
    .await
    .unwrap();
    c.execute(
        "INSERT INTO download_processing(candidate_id,policy_revision,status,next_attempt_at,created_at,updated_at,import_anyway)VALUES(?,1,'queued',100,100,100,?)",
        params![candidate.clone(), i64::from(import_anyway)],
    )
    .await
    .unwrap();
    c.execute("UPDATE download_processing SET status='checking',preflight_attempts=1,total_preflight_attempts=1 WHERE candidate_id=?",[candidate.clone()]).await.unwrap();
    c.execute("INSERT INTO remote_path_mappings(media_type,host,remote_path,remote_kind,remote_key,local_path)VALUES(?1,'fixture.invalid',?2,'posix',?2,?3)",params![domain,format!("/downloads{suffix}"),downloads]).await.unwrap();
    OwnedImport {
        candidate_id: candidate,
        target: if movie {
            MediaTarget::Movie(id)
        } else {
            MediaTarget::Episode(id)
        },
        source,
        destination,
        mode: Mode::Copy,
        expected_size: 17,
        quality_id: 3,
        revision_json: "{\"version\":1,\"real\":0,\"is_repack\":false}".into(),
        edition: None,
        policy_revision: 1,
        total_preflight_attempts: 1,
        mapping: Some(crate::remote_paths::MappingRef {
            id: c.last_insert_rowid(),
            revision: 1,
        }),
        host: "fixture.invalid".into(),
        media: None,
    }
}

/// Preserve every stat fact used after a rename, including the original nanosecond mtime.
pub(super) fn rewrite_original(path: &std::path::Path, bytes: &[u8]) {
    let before = path.metadata().unwrap();
    assert_eq!(bytes.len() as u64, before.len());
    std::fs::write(path, bytes).unwrap();
    std::fs::File::open(path)
        .unwrap()
        .set_modified(before.modified().unwrap())
        .unwrap();
    let after = path.metadata().unwrap();
    assert_eq!((before.dev(), before.ino()), (after.dev(), after.ino()));
    assert_eq!(before.modified().unwrap(), after.modified().unwrap());
}

/// Restore the exact historical shape in scratch storage, re-enabling the guard before use.
pub(super) async fn remove_legacy_digest(c: &Connection, op: &str) {
    let tx = c.transaction().await.unwrap();
    let trigger: String = tx.query("SELECT sql FROM sqlite_master WHERE type='trigger' AND name='candidate_import_immutable'", ()).await.unwrap().next().await.unwrap().unwrap().get(0).unwrap();
    tx.execute_batch("DROP TRIGGER candidate_import_immutable")
        .await
        .unwrap();
    tx.execute("UPDATE rss_candidate_imports SET old_file_json=json_remove(old_file_json,'$.sha256') WHERE operation_id=?", [op]).await.unwrap();
    tx.execute_batch(&trigger).await.unwrap();
    tx.commit().await.unwrap();
}

#[test]
fn replacements_recheck_captured_bytes_before_publication_and_after_interruption() {
    run_bounded("replacement_original_integrity", async {
        for movie in [false, true] {
            for mutation in [
                "rewrite", "recreate", "symlink", "missing", "legacy", "retired",
            ] {
                phase(mutation);
                let dir = Scratch::new();
                let db = dir.database().await;
                let input = fixture(&dir, &db, movie, false).await;
                let destination = input.destination.clone();
                let source = input.source.clone();
                let op = prepare_owned(db.clone(), input)
                    .await
                    .unwrap()
                    .id
                    .to_string();
                let c = db.connect().await.unwrap();
                let old = owned::facts(&c, &op).await.unwrap().unwrap().old.unwrap();
                let path = std::path::Path::new(&old.path);
                let artifact = old.recovery_path().unwrap();
                let target = if movie {
                    MediaTarget::Movie(1)
                } else {
                    MediaTarget::Episode(1)
                };
                match mutation {
                    "legacy" => remove_legacy_digest(&c, &op).await,
                    "rewrite" => rewrite_original(path, b"impostor-media"),
                    "recreate" => {
                        let mtime = path.metadata().unwrap().modified().unwrap();
                        std::fs::remove_file(path).unwrap();
                        std::fs::write(path, b"impostor-media").unwrap();
                        std::fs::File::open(path)
                            .unwrap()
                            .set_modified(mtime)
                            .unwrap();
                    }
                    "retired" => {
                        let (plan, stage) = stage_and_publish(&db, &op, true).await;
                        commit(&c, &op, &target, &plan, &stage, None).await.unwrap();
                        let checkpoint = old.prepare_retirement().unwrap();
                        c.execute("UPDATE rss_candidate_imports SET retirement_json=? WHERE operation_id=?", params![json(&checkpoint).unwrap(), op.clone()]).await.unwrap();
                        old.retire(&checkpoint).unwrap();
                        // Crash between the rename and its DB checkpoint; a retry must not
                        // certify an in-place edit of the purported recovery artifact.
                        rewrite_original(std::path::Path::new(&artifact), b"impostor-media");
                    }
                    _ => {
                        std::fs::rename(path, dir.path("untouched")).unwrap();
                        if mutation == "symlink" {
                            std::os::unix::fs::symlink(dir.path("untouched"), path).unwrap();
                        }
                    }
                }
                drop(c);
                drop(db);
                let db = dir.database().await;
                assert!(
                    execute(db.clone(), &op).await.is_err(),
                    "{movie} {mutation}"
                );
                assert_eq!(std::fs::read(&source).unwrap(), b"new-media-content");
                let c = db.connect().await.unwrap();
                assert_eq!(
                    owned::facts(&c, &op)
                        .await
                        .unwrap()
                        .unwrap()
                        .retirement_state,
                    "pending"
                );
                if mutation == "retired" {
                    assert_eq!(std::fs::read(&artifact).unwrap(), b"impostor-media");
                    assert_eq!(std::fs::read(&destination).unwrap(), b"new-media-content");
                    assert_eq!(count(&db, "import_history").await, 1);
                } else {
                    assert!(!std::path::Path::new(&destination).exists());
                    assert!(!std::path::Path::new(&artifact).exists());
                    assert_eq!(owned::ownership(&c, &target).await.unwrap().3, Some(1));
                    assert_eq!(count(&db, "import_history").await, 0);
                    match mutation {
                        "symlink" | "missing" => {
                            assert_eq!(path.is_symlink(), mutation == "symlink");
                            assert_eq!(
                                std::fs::read(dir.path("untouched")).unwrap(),
                                b"original-media"
                            );
                        }
                        "legacy" => assert_eq!(std::fs::read(path).unwrap(), b"original-media"),
                        _ => assert_eq!(std::fs::read(path).unwrap(), b"impostor-media"),
                    }
                }
            }
        }
    });
}

pub(super) async fn replacements() {
    linked_preview_retains_prior_path_diagnosis().await;
    custom_format_naming_changes_reject_before_journaling().await;
    // These cases share one owned database at a time, retaining its effect permit through recovery.
    changed_original_title_or_format_policy_prevents_owned_replacement().await;
    legacy_owned_journals_revalidate_current_policy_before_recovery().await;
    legacy_revision_marker_conflict_preserves_sources().await;
    // Real owned producer and journal transitions, not fabricated replacement sidecars.
    for (movie, shared) in [(false, false), (true, false), (false, true)] {
        let dir = Scratch::new();
        let db = dir.database().await;
        let input = fixture(&dir, &db, movie, shared).await;
        let candidate = input.candidate_id.clone();
        let source = input.source.clone();
        let destination = input.destination.clone();
        let repeat = OwnedImport {
            candidate_id: input.candidate_id.clone(),
            target: if movie {
                MediaTarget::Movie(1)
            } else {
                MediaTarget::Episode(1)
            },
            source: input.source.clone(),
            destination: input.destination.clone(),
            mode: input.mode,
            expected_size: input.expected_size,
            quality_id: input.quality_id,
            revision_json: input.revision_json.clone(),
            edition: None,
            policy_revision: input.policy_revision,
            total_preflight_attempts: input.total_preflight_attempts,
            mapping: input.mapping,
            host: input.host.clone(),
            media: input.media.clone(),
        };
        let op = prepare_owned(db.clone(), input)
            .await
            .unwrap()
            .id
            .to_string();
        assert_eq!(
            prepare_owned(db.clone(), repeat)
                .await
                .unwrap()
                .id
                .to_string(),
            op
        );
        let c = db.connect().await.unwrap();
        let (plan, stage) = stage_and_publish(&db, &op, true).await;
        // DB failure after successful publication preserves original associations and bytes.
        c.execute_batch("CREATE TRIGGER injected_owned_history BEFORE INSERT ON import_history BEGIN SELECT RAISE(ABORT,'injected failure');END;").await.unwrap();
        let target = if movie {
            MediaTarget::Movie(1)
        } else {
            MediaTarget::Episode(1)
        };
        assert!(commit(&c, &op, &target, &plan, &stage, None).await.is_err());
        let oldpath = dir.path(if movie {
            "movies/old.mkv"
        } else {
            "tv/old.mkv"
        });
        assert_eq!(std::fs::read(&oldpath).unwrap(), b"original-media");
        assert_eq!(owned::ownership(&c, &target).await.unwrap().3, Some(1));
        assert_eq!(count(&db, "import_history").await, 0);
        c.execute_batch("DROP TRIGGER injected_owned_history;")
            .await
            .unwrap();
        drop(c);
        drop(db);
        let db = dir.database().await;
        let c = db.connect().await.unwrap();
        commit(&c, &op, &target, &plan, &stage, None).await.unwrap();
        let facts = owned::facts(&c, &op).await.unwrap().unwrap();
        let old = facts.old.unwrap();
        if !shared {
            let checkpoint = old.prepare_retirement().unwrap();
            c.execute(
                "UPDATE rss_candidate_imports SET retirement_json=? WHERE operation_id=?",
                params![json(&checkpoint).unwrap(), op.clone()],
            )
            .await
            .unwrap();
            old.retire(&checkpoint).unwrap();
            // Interrupt before checkpoint, then create unrelated bytes at original pathname.
            std::fs::write(&oldpath, b"reappeared-unrelated").unwrap();
        }
        drop(c);
        drop(db);
        let db = dir.database().await;
        if shared {
            let held = acquire(&db, "other-operation").unwrap();
            assert_eq!(
                start_owned(db.clone(), &op).await.unwrap(),
                StartOwned::Busy
            );
            drop(held);
            assert_eq!(
                start_owned(db.clone(), &op).await.unwrap(),
                StartOwned::Started
            );
            wait_owned_complete(&db, &op).await;
        } else {
            assert_eq!(execute(db.clone(), &op).await.unwrap().status, "complete");
        }
        assert_eq!(std::fs::read(&source).unwrap(), b"new-media-content");
        assert_eq!(std::fs::read(&destination).unwrap(), b"new-media-content");
        assert_eq!(
            std::fs::read(&oldpath).unwrap(),
            if shared {
                b"original-media".as_slice()
            } else {
                b"reappeared-unrelated".as_slice()
            }
        );
        if !shared {
            assert_eq!(
                std::fs::read(old.recovery_path().unwrap()).unwrap(),
                b"original-media"
            );
        }
        let c = db.connect().await.unwrap();
        let state: String = c
            .query(
                "SELECT retirement_state FROM rss_candidate_imports WHERE candidate_id=?",
                [candidate],
            )
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get(0)
            .unwrap();
        assert_eq!(
            state,
            if shared {
                "shared_retained"
            } else {
                "quarantined"
            }
        );
        assert_eq!(count(&db, "import_history").await, 1);
        assert_eq!(execute(db.clone(), &op).await.unwrap().status, "complete");
        assert_eq!(count(&db, "import_history").await, 1);
        let table = if movie {
            "movie_file_id"
        } else {
            "episode_file_id"
        };
        let fid = owned::ownership(&c, &target).await.unwrap().3.unwrap();
        let quality: i64 = c
            .query(
                &format!("SELECT quality_id FROM file_metadata WHERE {table}=?"),
                [fid],
            )
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get(0)
            .unwrap();
        assert_eq!(quality, 3);
        // Import/restart retains the immutable receipt facts alongside the new quality.
        let factual=c.query(&format!("SELECT original_release_title,languages_json,indexer_flags FROM file_metadata WHERE {table}=?"),[fid]).await.unwrap().next().await.unwrap().unwrap();
        assert!(factual.get::<String>(0).unwrap().contains("1080p.WEB-DL"));
        assert_eq!(factual.get::<String>(1).unwrap(), "[1]");
        assert_eq!(factual.get::<i64>(2).unwrap(), 1);

        if movie {
            assert_eq!(fid, 1);
        } else {
            // Mounted file API must hide only explicitly retired TV records.
            let app =
                crate::media_files::router(db.clone()).merge(crate::library::router(db.clone()));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let http = reqwest::Client::new();
            let oldurl = format!("http://{address}/api/v1/tv/files/1");
            assert_eq!(
                http.get(&oldurl).send().await.unwrap().status().as_u16(),
                if shared { 200 } else { 404 }
            );
            assert_eq!(
                http.get(format!("http://{address}/api/v1/tv/files/99"))
                    .send()
                    .await
                    .unwrap()
                    .status()
                    .as_u16(),
                200
            );
            let bytes = http
                .get(format!("http://{address}/api/v1/tv/files?series_id=1"))
                .send()
                .await
                .unwrap()
                .bytes()
                .await
                .unwrap();
            let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(body["total"], if shared { 3 } else { 2 });
            if !shared {
                assert_eq!(
                    http.put(&oldurl)
                        .header("content-type", "application/json")
                        .body("{\"quality\":{\"quality_id\":3}}")
                        .send()
                        .await
                        .unwrap()
                        .status()
                        .as_u16(),
                    404
                );
            }
            let bytes = http
                .get(format!("http://{address}/api/v1/tv/series/1"))
                .send()
                .await
                .unwrap()
                .bytes()
                .await
                .unwrap();
            let series: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(
                series["statistics"]["file_count"],
                if shared { 3 } else { 2 }
            );
            server.abort();
            let _ = server.await;
        }
        drop(c);
        drop(db);
    }
    let dir = Scratch::new();
    let db = dir.database().await;
    let input = fixture(&dir, &db, true, false).await;
    let op = prepare_owned(db.clone(), input)
        .await
        .unwrap()
        .id
        .to_string();
    let (plan, stage) = stage_and_publish(&db, &op, true).await;
    let c = db.connect().await.unwrap();
    commit(&c, &op, &MediaTarget::Movie(1), &plan, &stage, None)
        .await
        .unwrap();
    std::fs::write(dir.path("movies/old.mkv"), b"changed-original-preserved").unwrap();
    let retirement_error = execute(db.clone(), &op).await.unwrap_err();
    assert_eq!(retirement_error.code(), "identity_changed");
    // Durable failures can outnumber the dispatch pool. Their journal alone blocks retries.
    assert!(!failed_owned(&op).unwrap());
    assert_eq!(
        retirement_error.path_failure_code(),
        Some("retirement_changed_cleanup")
    );
    assert_eq!(
        start_owned(db.clone(), &op).await.unwrap_err().code(),
        "resume_required"
    );
    c.execute("UPDATE download_processing SET resume_requested=1 WHERE candidate_id=(SELECT candidate_id FROM rss_candidate_imports WHERE operation_id=?)",[op.clone()]).await.unwrap();
    let held = acquire(&db, "other-operation").unwrap();
    assert_eq!(
        start_owned(db.clone(), &op).await.unwrap(),
        StartOwned::Busy
    );
    drop(held);
    c.execute_batch("CREATE TRIGGER injected_start_commit BEFORE UPDATE ON download_processing WHEN NEW.resume_requested=0 BEGIN SELECT RAISE(ABORT,'injected start checkpoint failure');END;").await.unwrap();
    assert!(start_owned(db.clone(), &op).await.is_err());
    assert!(!permit_held(db.permit_id()));
    let flag: i64 = c
        .query("SELECT resume_requested FROM download_processing", ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap();
    assert_eq!(flag, 1);
    c.execute_batch("DROP TRIGGER injected_start_commit;")
        .await
        .unwrap();
    assert_eq!(
        start_owned(db.clone(), &op).await.unwrap(),
        StartOwned::Started
    );
    wait_permit_released(db.permit_id(), Some(&db), Some(&op)).await;
    assert_eq!(
        start_owned(db.clone(), &op).await.unwrap_err().code(),
        "resume_required"
    );
    assert_eq!(
        std::fs::read(dir.path("movies/old.mkv")).unwrap(),
        b"changed-original-preserved"
    );
    assert_eq!(status(db.clone(), &op).await.unwrap().status, "committed");
    assert_eq!(count(&db, "import_history").await, 1);
    // A failed error-status write must not grant the worker unlimited automatic retries.
    c.execute_batch("CREATE TRIGGER injected_error_persist BEFORE UPDATE OF error_code ON import_journal WHEN NEW.error_code IS NOT NULL BEGIN SELECT RAISE(ABORT,'owned failure persistence unavailable');END;").await.unwrap();
    c.execute("UPDATE download_processing SET resume_requested=1", ())
        .await
        .unwrap();
    assert_eq!(
        execute(db.clone(), &op).await.unwrap_err().code(),
        "identity_changed"
    );
    assert!(status(db.clone(), &op).await.unwrap().error_code.is_none());
    assert!(failed_owned(&op).unwrap());
    let flag: i64 = c
        .query("SELECT resume_requested FROM download_processing", ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap();
    assert_eq!(
        flag, 0,
        "Manual owned execution consumes pending retry authority too"
    );
    assert_eq!(
        start_owned(db.clone(), &op).await.unwrap_err().code(),
        "resume_required"
    );
    c.execute_batch("DROP TRIGGER injected_error_persist;")
        .await
        .unwrap();
    assert_eq!(
        std::fs::read(dir.path("movies/old.mkv")).unwrap(),
        b"changed-original-preserved"
    );
    drop(c);
    drop(db);
    let dir = Scratch::new();
    let db = dir.database().await;
    let input = fixture(&dir, &db, true, false).await;
    let op = prepare_owned(db.clone(), input)
        .await
        .unwrap()
        .id
        .to_string();
    let (plan, stage) = stage_and_publish(&db, &op, true).await;
    let c = db.connect().await.unwrap();
    commit(&c, &op, &MediaTarget::Movie(1), &plan, &stage, None)
        .await
        .unwrap();
    c.execute_batch("CREATE TRIGGER injected_retirement_checkpoint BEFORE UPDATE OF retirement_json ON rss_candidate_imports BEGIN SELECT RAISE(ABORT,'retirement checkpoint unavailable');END;").await.unwrap();
    assert!(execute(db.clone(), &op).await.is_err());
    assert_eq!(
        std::fs::read(dir.path("movies/old.mkv")).unwrap(),
        b"original-media"
    );
    c.execute_batch("DROP TRIGGER injected_retirement_checkpoint;")
        .await
        .unwrap();
    assert_eq!(
        execute(db.clone(), &op).await.unwrap_err().code(),
        "unowned_artifact"
    );
    assert_eq!(
        std::fs::read(dir.path("movies/old.mkv")).unwrap(),
        b"original-media"
    );
}

async fn changed_original_title_or_format_policy_prevents_owned_replacement() {
    for movie in [false, true] {
        let dir = Scratch::new();
        let db = dir.database().await;
        let input = fixture(&dir, &db, movie, false).await;
        let oldpath = dir.path(if movie {
            "movies/old.mkv"
        } else {
            "tv/old.mkv"
        });
        let operation = prepare_owned(db.clone(), input)
            .await
            .unwrap()
            .id
            .to_string();
        let c = db.connect().await.unwrap();
        let domain = if movie { "movies" } else { "tv" };
        // Original title is part of the replacement identity snapshot, not decorative metadata.
        c.execute("UPDATE file_metadata SET original_release_title='changed-after-preview' WHERE media_type=?",[domain]).await.unwrap();
        // Require the identity rejection; an unrelated import_busy error proves nothing here.
        assert_eq!(
            execute(db.clone(), &operation).await.unwrap_err().code(),
            "target_changed"
        );
        assert_eq!(std::fs::read(&oldpath).unwrap(), b"original-media");
        assert_eq!(count(&db, "import_history").await, 0);
    }
    for movie in [false, true] {
        let dir = Scratch::new();
        let db = dir.database().await;
        let input = fixture(&dir, &db, movie, false).await;
        let oldpath = dir.path(if movie {
            "movies/old.mkv"
        } else {
            "tv/old.mkv"
        });
        let operation = prepare_owned(db.clone(), input)
            .await
            .unwrap()
            .id
            .to_string();
        let c = db.connect().await.unwrap();
        // Frozen facts never freeze policy: a changed minimum is checked before placement.
        c.execute(
            "UPDATE quality_profile_policies SET min_format_score=1 WHERE media_type=?",
            [if movie { "movies" } else { "tv" }],
        )
        .await
        .unwrap();
        // Require policy rejection rather than any error from the execution boundary.
        assert_eq!(
            execute(db.clone(), &operation).await.unwrap_err().code(),
            "preflight_changed"
        );
        assert_eq!(std::fs::read(&oldpath).unwrap(), b"original-media");
        assert_eq!(count(&db, "import_history").await, 0);
    }
}

async fn legacy_owned_journals_revalidate_current_policy_before_recovery() {
    for movie in [false, true] {
        for published in [false, true] {
            for blocked in [false, true] {
                let dir = Scratch::new();
                let db = dir.database().await;
                let input = fixture(&dir, &db, movie, false).await;
                let candidate = input.candidate_id.clone();
                let destination = input.destination.clone();
                let operation = prepare_owned(db.clone(), input)
                    .await
                    .unwrap()
                    .id
                    .to_string();
                if published {
                    stage_and_publish(&db, &operation, true).await;
                }
                let c = db.connect().await.unwrap();
                legacy_provenance(&c, &operation, &candidate, false).await;
                assert!(
                    owned::facts(&c, &operation)
                        .await
                        .unwrap()
                        .unwrap()
                        .evidence
                        .is_none()
                );
                // A reachable native policy, whose required provider flag is unavailable
                // in the old receipt. This also exercises prewarm/cached-only commit scoring.
                let media = if movie { "movies" } else { "tv" };
                let specs = serde_json::json!([{"name":"Freeleech","required":false,"negate":false,"condition":{"kind":"indexer_flag","value":1}}]).to_string();
                c.execute("INSERT INTO custom_formats(media_type,name,include_when_renaming,specifications_json)VALUES(?,'Legacy flag',0,?)",params![media,specs]).await.unwrap();
                c.execute("INSERT INTO quality_profile_format_scores(profile_id,format_id,media_type,score)VALUES(?,?,?,10)",params![if movie {2}else{1},c.last_insert_rowid(),media]).await.unwrap();
                if blocked {
                    c.execute(
                        "UPDATE quality_profile_policies SET min_format_score=1 WHERE media_type=?",
                        [if movie { "movies" } else { "tv" }],
                    )
                    .await
                    .unwrap();
                }
                drop(c);
                drop(db);
                let db = dir.database().await;
                if published && !blocked {
                    let c = db.connect().await.unwrap();
                    let record = load(&c, &operation).await.unwrap();
                    let plan = record.plan.unwrap();
                    let stage = record.stage.unwrap();
                    owned::before(&c, &operation, &record.target).await.unwrap();
                    commit(&c, &operation, &record.target, &plan, &stage, None)
                        .await
                        .unwrap();
                    // The committed association is authoritative: pending retirement must
                    // finish even when policy becomes restrictive after the commit.
                    c.execute(
                        "UPDATE quality_profile_policies SET min_format_score=1 WHERE media_type=?",
                        [if movie { "movies" } else { "tv" }],
                    )
                    .await
                    .unwrap();
                }
                let outcome = execute(db.clone(), &operation).await;
                let old = dir.path(if movie {
                    "movies/old.mkv"
                } else {
                    "tv/old.mkv"
                });
                if blocked {
                    assert_eq!(outcome.unwrap_err().code(), "preflight_changed");
                    assert_eq!(std::fs::read(&old).unwrap(), b"original-media");
                    assert_eq!(count(&db, "import_history").await, 0);
                    if !published {
                        assert!(!std::path::Path::new(&destination).exists());
                    }
                } else {
                    assert_eq!(outcome.unwrap().status, "complete");
                    assert_eq!(std::fs::read(&destination).unwrap(), b"new-media-content");
                    assert_eq!(count(&db, "import_history").await, 1);
                    let c = db.connect().await.unwrap();
                    let sql = if movie {
                        "SELECT original_release_title,languages_json,indexer_flags FROM file_metadata WHERE movie_file_id=(SELECT id FROM movie_files WHERE movie_id=1)"
                    } else {
                        "SELECT original_release_title,languages_json,indexer_flags FROM file_metadata WHERE episode_file_id=(SELECT episode_file_id FROM episodes WHERE id=1)"
                    };
                    let row = c
                        .query(sql, ())
                        .await
                        .unwrap()
                        .next()
                        .await
                        .unwrap()
                        .unwrap();
                    assert_eq!(row.get::<Option<String>>(0).unwrap(), None);
                    assert_eq!(row.get::<Option<String>>(1).unwrap(), None);
                    assert_eq!(row.get::<Option<i64>>(2).unwrap(), None);
                }
            }
        }
        let dir = Scratch::new();
        let db = dir.database().await;
        let input = fixture(&dir, &db, movie, false).await;
        let candidate = input.candidate_id.clone();
        let operation = prepare_owned(db.clone(), input)
            .await
            .unwrap()
            .id
            .to_string();
        let c = db.connect().await.unwrap();
        legacy_provenance(&c, &operation, &candidate, true).await;
        assert!(
            execute(db.clone(), &operation).await.is_err(),
            "Invalid immutable expected size must fail closed"
        );
        assert_eq!(count(&db, "import_history").await, 0);
        assert_eq!(
            std::fs::read(dir.path(if movie {
                "movies/old.mkv"
            } else {
                "tv/old.mkv"
            }))
            .unwrap(),
            b"original-media"
        );
    }
}

async fn legacy_provenance(c: &Connection, operation: &str, candidate: &str, invalid_size: bool) {
    // Fixture-only historical shape: old journals had expected_size but no comparison
    // facts or revision binding. Preserve this genuinely legacy coverage as new journals evolve.
    // Temporarily relax immutable guards in this scratch transaction, restore the exact
    // trigger definitions, and only then invoke application recovery. No migration changes.
    let tx = c.transaction().await.unwrap();
    let mut triggers = Vec::new();
    for name in [
        "candidate_import_immutable",
        "rss_comparison_facts_update",
        "rss_candidate_transition",
    ] {
        let sql: String = tx
            .query(
                "SELECT sql FROM sqlite_master WHERE type='trigger' AND name=?",
                [name],
            )
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get(0)
            .unwrap();
        tx.execute_batch(&format!("DROP TRIGGER {name}"))
            .await
            .unwrap();
        triggers.push(sql);
    }
    tx.execute("UPDATE rss_candidate_imports SET provenance_json=json_remove(provenance_json,'$.comparison_facts','$.revision_binding') WHERE operation_id=?",[operation]).await.unwrap();
    if invalid_size {
        tx.execute("UPDATE rss_candidate_imports SET provenance_json=json_set(provenance_json,'$.expected_size',0) WHERE operation_id=?",[operation]).await.unwrap();
    }
    tx.execute(
        "UPDATE rss_candidates SET comparison_facts_json=NULL WHERE id=?",
        [candidate],
    )
    .await
    .unwrap();
    for sql in triggers {
        tx.execute_batch(&sql).await.unwrap();
    }
    tx.commit().await.unwrap();
    assert!(
        c.execute(
            "UPDATE rss_candidate_imports SET provenance_json='{}' WHERE operation_id=?",
            [operation]
        )
        .await
        .is_err(),
        "Historical fixture must restore immutability"
    );
}

// Kept in the existing serial import test, which owns the process-wide execution permit.
async fn custom_format_naming_changes_reject_before_journaling() {
    for movie in [false, true] {
        for change in ["name", "include", "definition", "illegal"] {
            let dir = Scratch::new();
            let db = dir.database().await;
            let mut input = fixture(&dir, &db, movie, false).await;
            let c = db.connect().await.unwrap();
            let media = if movie { "movies" } else { "tv" };
            let column = if movie {
                "standard_movie_format"
            } else {
                "standard_episode_format"
            };
            c.execute(&format!("UPDATE naming_settings SET revision=revision+1,rename_enabled=1,replace_illegal_characters=0,{column}='CF-{{Custom Formats}}' WHERE domain=?"), [media]).await.unwrap();
            let specs = serde_json::json!([{"name":"Title","negate":false,"required":false,"condition":{"kind":"release_title","pattern":"WEB-DL"}}]).to_string();
            c.execute("INSERT INTO custom_formats(media_type,name,include_when_renaming,specifications_json)VALUES(?,'Before',1,?)",params![media,specs]).await.unwrap();
            let accepted = crate::search::downloaded::evaluate_receipt(
                &c,
                &input.target,
                &input.source,
                input.expected_size,
                &input.candidate_id,
                true,
            )
            .await
            .unwrap()
            .accepted
            .unwrap();
            input.destination = crate::naming::destination::resolve_owned_destination(
                &c,
                &input.target,
                &accepted.root,
                &accepted.basename,
                accepted.quality_id,
                &accepted.revision_binding.effective,
                accepted.edition.as_deref(),
                &accepted.evidence,
                None,
            )
            .await
            .unwrap();
            assert!(input.destination.ends_with("CF-Before.mkv"));
            match change {
                "name" => {
                    c.execute("UPDATE custom_formats SET name='After'", ())
                        .await
                        .unwrap();
                }
                "include" => {
                    c.execute("UPDATE custom_formats SET include_when_renaming=0", ())
                        .await
                        .unwrap();
                }
                "definition" => {
                    c.execute("UPDATE custom_formats SET specifications_json=replace(specifications_json,'WEB-DL','impossible')",()).await.unwrap();
                }
                _ => {
                    c.execute("UPDATE custom_formats SET name='private/secret'", ())
                        .await
                        .unwrap();
                }
            }
            // Exact-input miss inside the writer must fail, never run regex work there.
            let tx = c
                .transaction_with_behavior(libsql::TransactionBehavior::Immediate)
                .await
                .unwrap();
            let outcome = crate::naming::destination::resolve_owned_destination(
                &tx,
                &input.target,
                &accepted.root,
                &accepted.basename,
                accepted.quality_id,
                &accepted.revision_binding.effective,
                accepted.edition.as_deref(),
                &accepted.evidence,
                None,
            )
            .await;
            assert!(matches!(
                outcome,
                Err(crate::naming::destination::DestinationError::Render(_))
            ));
            tx.rollback().await.unwrap();
            let source = input.source.clone();
            let error = prepare_owned(db.clone(), input).await.unwrap_err();
            assert_eq!(error.code(), "preflight_changed", "{change}");
            assert!(!format!("{error:?}").contains("private/secret"));
            assert_eq!(
                std::fs::read(dir.path(&format!("{media}/old.mkv"))).unwrap(),
                b"original-media"
            );
            assert_eq!(std::fs::read(source).unwrap(), b"new-media-content");
            assert_eq!(count(&db, "operations").await, 0);
        }
    }
}

async fn legacy_revision_marker_conflict_preserves_sources() {
    for movie in [false, true] {
        for published in [false, true] {
            let dir = Scratch::new();
            let db = dir.database().await;
            let mut input = fixture(&dir, &db, movie, false).await;
            let stem = if movie {
                "Movie.2020.1080p.WEB-DL.RERIP2"
            } else {
                "TV.S01E01.1080p.WEB-DL.RERIP2"
            };
            let source = dir.path(&format!("downloads/{stem}.mkv"));
            std::fs::copy(&input.source, &source).unwrap();
            input.source = source.clone();
            input.destination = dir.path(&format!(
                "{}/{stem}.mkv",
                if movie { "movies" } else { "tv" }
            ));
            let factual = serde_json::json!({"version":3,"real":0,"is_repack":true});
            input.revision_json = serde_json::to_string(&crate::media_files::FileRevision {
                version: 3,
                real: 0,
                is_repack: true,
            })
            .unwrap();
            let candidate = input.candidate_id.clone();
            let c = db.connect().await.unwrap();
            // Construct the modern valid preparation first. This scratch-only rewrite
            // restores trigger definitions before the application is ever invoked.
            let tx = c.transaction().await.unwrap();
            let mut triggers = Vec::new();
            for name in ["rss_candidate_transition", "rss_comparison_facts_update"] {
                let sql: String = tx
                    .query("SELECT sql FROM sqlite_master WHERE name=?", [name])
                    .await
                    .unwrap()
                    .next()
                    .await
                    .unwrap()
                    .unwrap()
                    .get(0)
                    .unwrap();
                tx.execute_batch(&format!("DROP TRIGGER {name}"))
                    .await
                    .unwrap();
                triggers.push(sql);
            }
            let raw: String = tx
                .query(
                    "SELECT comparison_facts_json FROM rss_candidates WHERE id=?",
                    [candidate.clone()],
                )
                .await
                .unwrap()
                .next()
                .await
                .unwrap()
                .unwrap()
                .get(0)
                .unwrap();
            let mut evidence: serde_json::Value = serde_json::from_str(&raw).unwrap();
            evidence["title"] = serde_json::json!(stem);
            evidence["revision"] =
                serde_json::json!({"parser_version":1,"value":factual,"explicit_marker":true});
            tx.execute(
                "UPDATE rss_candidates SET comparison_facts_json=? WHERE id=?",
                params![evidence.to_string(), candidate.clone()],
            )
            .await
            .unwrap();
            for sql in triggers {
                tx.execute_batch(&sql).await.unwrap();
            }
            tx.commit().await.unwrap();
            let operation = prepare_owned(db.clone(), input)
                .await
                .unwrap()
                .id
                .to_string();
            if published {
                stage_and_publish(&db, &operation, true).await;
            }
            legacy_provenance(&c, &operation, &candidate, false).await;
            // Historical parser missed RERIP2 and accepted baseline. Represent its
            // immutable journal exactly; new parsing must block, not rewrite history.
            let tx = c.transaction().await.unwrap();
            let sql: String = tx
                .query(
                    "SELECT sql FROM sqlite_master WHERE name='candidate_import_immutable'",
                    (),
                )
                .await
                .unwrap()
                .next()
                .await
                .unwrap()
                .unwrap()
                .get(0)
                .unwrap();
            tx.execute_batch("DROP TRIGGER candidate_import_immutable")
                .await
                .unwrap();
            tx.execute(
                "UPDATE rss_candidate_imports SET revision_json=? WHERE operation_id=?",
                params![
                    serde_json::json!({"version":1,"real":0,"is_repack":false}).to_string(),
                    operation.clone()
                ],
            )
            .await
            .unwrap();
            tx.execute_batch(&sql).await.unwrap();
            tx.commit().await.unwrap();
            let row=c.query("SELECT revision_json,provenance_json FROM rss_candidate_imports WHERE operation_id=?",[operation.clone()]).await.unwrap().next().await.unwrap().unwrap();
            let frozen = (row.get::<String>(0).unwrap(), row.get::<String>(1).unwrap());
            // Release the retained query row as well as its connection before reopening;
            // the fixture must not hold the old database read lock during recovery.
            drop(row);
            drop(c);
            drop(db);
            let db = dir.database().await;
            let error = execute(db.clone(), &operation).await.unwrap_err();
            assert_eq!(
                error.code(),
                "preflight_changed",
                "movie={movie} published={published}: {error:?}"
            );
            assert_eq!(std::fs::read(&source).unwrap(), b"new-media-content");
            assert_eq!(
                std::fs::read(dir.path(if movie {
                    "movies/old.mkv"
                } else {
                    "tv/old.mkv"
                }))
                .unwrap(),
                b"original-media"
            );
            assert_eq!(count(&db, "import_history").await, 0);
            let c = db.connect().await.unwrap();
            let persisted: String = c
                .query(
                    "SELECT error_code FROM import_journal WHERE operation_id=?",
                    [operation.clone()],
                )
                .await
                .unwrap()
                .next()
                .await
                .unwrap()
                .unwrap()
                .get(0)
                .unwrap();
            assert_eq!(persisted, "preflight_changed");
            let row=c.query("SELECT revision_json,provenance_json FROM rss_candidate_imports WHERE operation_id=?",[operation]).await.unwrap().next().await.unwrap().unwrap();
            assert_eq!(
                (row.get::<String>(0).unwrap(), row.get::<String>(1).unwrap()),
                frozen
            );
        }
    }
}

async fn linked_preview_retains_prior_path_diagnosis() {
    for movie in [false, true] {
        for (marker, error) in [
            ("hc021_source_missing_prepare", "source_unavailable"),
            ("hc021_unresolved_attempt", "interrupted"),
            ("hc021_unresolved_attempt", "quality_rejected"),
        ] {
            let dir = Scratch::new();
            let db = dir.database().await;
            let mut input = fixture(&dir, &db, movie, false).await;
            let candidate = input.candidate_id.clone();
            let domain = if movie {
                crate::api::MediaDomain::Movies
            } else {
                crate::api::MediaDomain::Tv
            };
            let c = db.connect().await.unwrap();
            // This older fixture has a checking attempt without a marker. It is unknown,
            // not proof that a current client output or source is healthy.
            assert_eq!(
                crate::health::retained_path_diagnostic(&db, domain).await,
                Err("check_failed")
            );
            let reasons = serde_json::to_string(&[marker]).unwrap();
            c.execute("UPDATE download_processing SET status='blocked',error_code=?,reasons_json=? WHERE candidate_id=? AND status='checking'", params![error,reasons.clone(),candidate.clone()]).await.unwrap();
            let expected = if marker == "hc021_source_missing_prepare" {
                Ok(Some("path_import_unavailable"))
            } else {
                Err("check_failed")
            };
            // A blocked receipt has settled: without a path cause it is no path problem. Only an
            // attempt still in progress stays unknown (#439).
            assert_eq!(
                crate::health::retained_path_diagnostic(&db, domain).await,
                expected.or(Ok(None)),
                "{error}"
            );
            c.execute("UPDATE download_processing SET status='queued',preflight_attempts=0,error_code=NULL WHERE candidate_id=? AND status='blocked'", [candidate.clone()]).await.unwrap();
            c.execute("UPDATE download_processing SET status='checking',preflight_attempts=1,total_preflight_attempts=2 WHERE candidate_id=? AND status='queued'", [candidate.clone()]).await.unwrap();
            // Explicit retry resets the round counter, but the new claim is lifetime attempt 2;
            // preparation must capture that attempt so its stale-claim fence remains meaningful.
            input.total_preflight_attempts = 2;
            assert_eq!(
                crate::health::retained_path_diagnostic(&db, domain).await,
                expected
            );
            // Real preparation validates current source/old file identities and atomically links
            // the receipt. It has not executed, committed associations, or repaired the prior failure.
            let operation = prepare_owned(db.clone(), input).await.unwrap();
            assert_eq!(operation.status, "preview");
            assert!(operation.error_code.is_none());
            assert!(operation.path_failure_code.is_none());
            let row = c.query("SELECT j.phase,j.error_code,j.path_failure_code,d.reasons_json,d.status FROM import_journal j JOIN rss_candidate_imports i ON i.operation_id=j.operation_id JOIN download_processing d ON d.candidate_id=i.candidate_id WHERE j.operation_id=?", [operation.id.to_string()]).await.unwrap().next().await.unwrap().unwrap();
            assert_eq!(row.get::<String>(0).unwrap(), "preview");
            assert!(row.get::<Option<String>>(1).unwrap().is_none());
            assert!(row.get::<Option<String>>(2).unwrap().is_none());
            assert_eq!(row.get::<String>(3).unwrap(), reasons);
            assert_eq!(row.get::<String>(4).unwrap(), "importing");
            assert_eq!(count(&db, "import_history").await, 0);
            assert_eq!(
                crate::health::retained_path_diagnostic(&db, domain).await,
                expected
            );
        }
    }
}

#[test]
fn legacy_shared_original_survives_different_path_resume() {
    run_bounded("legacy_shared_retained", async {
        let dir = Scratch::new();
        let db = dir.database().await;
        let input = fixture(&dir, &db, false, true).await;
        let op = prepare_owned(db.clone(), input)
            .await
            .unwrap()
            .id
            .to_string();
        let c = db.connect().await.unwrap();
        let old = owned::facts(&c, &op).await.unwrap().unwrap().old.unwrap();
        let bytes = std::fs::read(&old.path).unwrap();
        remove_legacy_digest(&c, &op).await;
        stage_and_publish(&db, &op, true).await;
        assert_eq!(execute(db.clone(), &op).await.unwrap().status, "complete");
        let facts = owned::facts(&c, &op).await.unwrap().unwrap();
        assert_eq!(facts.retirement_state, "shared_retained");
        assert!(facts.old.unwrap().lacks_legacy_digest());
        assert_eq!(std::fs::read(&old.path).unwrap(), bytes);
        let retained: i64 = c
            .query("SELECT episode_file_id FROM episodes WHERE id=2", ())
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get(0)
            .unwrap();
        assert_eq!(retained, old.file_id);
        assert_eq!(count(&db, "import_history").await, 1);
    });
}

#[tokio::test]
async fn import_notifications_freeze_file_and_client_facts() {
    use crate::api::MediaDomain;
    use crate::notifications::events::{self, EventKind, EventRow, Scope};
    for (movie, shared) in [(false, false), (true, false), (false, true)] {
        let dir = Scratch::new();
        let db = dir.database().await;
        let input = fixture(&dir, &db, movie, shared).await;
        let c = db.connect().await.unwrap();
        let domain = if movie {
            MediaDomain::Movies
        } else {
            MediaDomain::Tv
        };
        let scope = Scope::Domain(domain);
        c.execute("INSERT INTO notifications(id,name,implementation,settings_json,created_at,updated_at) VALUES(?,'test','webhook','{}',1,1)",[Uuid::new_v4().to_string()]).await.unwrap();
        c.execute("INSERT INTO notification_scopes(notification_id,media_type,on_import,on_upgrade) SELECT id,?,1,1 FROM notifications",[scope.as_str()]).await.unwrap();
        let target = if movie {
            MediaTarget::Movie(1)
        } else {
            MediaTarget::Episode(1)
        };
        let op = prepare_owned(db.clone(), input)
            .await
            .unwrap()
            .id
            .to_string();
        let (plan, stage) = stage_and_publish(&db, &op, true).await;
        commit(&c, &op, &target, &plan, &stage, None).await.unwrap();
        let payload = c
            .query(
                "SELECT payload_json FROM notification_events WHERE kind='import'",
                (),
            )
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get::<String>(0)
            .unwrap();
        let event = EventRow {
            sequence: 1,
            kind: EventKind::Import,
            scope,
            subject_id: Some(1),
            payload: serde_json::from_str(&payload).unwrap(),
            tag_ids: None,
        };
        let message = events::build(&c, &event, domain).await.unwrap();
        let file = if movie { "movieFile" } else { "episodeFile" };
        let prefix = if movie { "radarr" } else { "sonarr" };
        let body = &message.json;
        assert_eq!(body[file]["quality"], "WEBDL-1080p");
        assert_eq!(body[file]["releaseGroup"], "GROUP");
        assert_eq!(body["downloadClient"], "Client");
        assert_eq!(body["downloadClientType"], "qbittorrent");
        assert!(body["downloadId"].is_string());
        assert_eq!(
            body["deletedFiles"].as_array().unwrap().len(),
            usize::from(!shared)
        );
        if !shared {
            assert_eq!(body["deletedFiles"][0]["quality"], "SDTV");
        }
        if !movie {
            assert_eq!(body["series"]["type"], "standard");
        }
        assert!(message.env.contains(&(
            format!("{prefix}_{}_releasegroup", file.to_lowercase()),
            "GROUP".into()
        )));
    }
}
