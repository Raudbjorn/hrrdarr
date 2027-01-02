use super::*;
struct Scratch(std::path::PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_dir_all(&self.0) {
            eprintln!("health scratch cleanup: {e}")
        }
    }
}
async fn fixture_all() -> (Scratch, Database, crate::db::PooledConnection) {
    let path = std::env::temp_dir().join(format!("hrrdarr-health-{}", Uuid::new_v4()));
    std::fs::create_dir(&path).unwrap();
    let db = Database::open_local(path.join("db")).await.unwrap();
    let c = db.connect().await.unwrap();
    (Scratch(path), db, c)
}
// These existing lifecycle cases deliberately use the original two-check registry.
// Extension cases below use fixture_all and exercise the actual twenty migration seeds (0051 adds two client backoff checks).
async fn fixture() -> (Scratch, Database, crate::db::PooledConnection) {
    let fixture = fixture_all().await;
    fixture
        .2
        .execute(
            "DELETE FROM health_checks WHERE check_key!='completed_download_handling'",
            (),
        )
        .await
        .unwrap();
    fixture
}
async fn init(c: &Connection, at: i64) -> Uuid {
    let epoch = Uuid::new_v4();
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await
        .unwrap();
    startup_at(&tx, at, epoch).await.unwrap();
    tx.commit().await.unwrap();
    epoch
}
async fn admit(c: &Connection, scope: HealthScope, at: i64) -> Uuid {
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await
        .unwrap();
    let v = manual(
        &tx,
        HealthCommandInput {
            scope,
            priority: CommandPriority::Normal,
        },
        at,
    )
    .await
    .unwrap();
    let id = match v {
        HealthAdmission::Queued { command_id, .. }
        | HealthAdmission::CoalescedQueued { command_id, .. } => command_id,
        HealthAdmission::Pending {
            active_command_id, ..
        } => active_command_id,
    };
    tx.commit().await.unwrap();
    id
}
async fn take(c: &Connection, id: Uuid, at: i64) -> HealthCommand {
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await
        .unwrap();
    let cmd = claim(&tx, id, at).await.unwrap();
    tx.commit().await.unwrap();
    cmd
}
async fn tick(c: &Connection, at: i64) {
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await
        .unwrap();
    sweep(&tx, at).await.unwrap();
    tx.commit().await.unwrap();
}
async fn dirty(c: &Connection, scope: HealthScope, at: i64) {
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await
        .unwrap();
    mark(&tx, &selection(&tx, scope, "1").await.unwrap(), CONFIG, at)
        .await
        .unwrap();
    tx.commit().await.unwrap();
}
async fn count(c: &Connection, sql: &str) -> i64 {
    c.query(sql, ())
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get(0)
        .unwrap()
}
fn warning(m: &HealthMember, text: &str) -> Option<HealthIssue> {
    Some(HealthIssue {
        identity: m.identity.clone(),
        severity: HealthSeverity::Warning,
        reason: "test_issue".into(),
        message: text.into(),
        wiki_url: "https://example.invalid/health".into(),
        compatibility_type: "ImportMechanismCheck".into(),
    })
}
#[tokio::test]
async fn health_selected_publication_union_retry_cancel_and_generation_fences() {
    let (_s, _db, c) = fixture().await;
    init(&c, 100).await;
    let id = admit(&c, HealthScope::Tv, 101).await;
    assert_eq!(id, admit(&c, HealthScope::Movies, 102).await);
    let cmd = take(&c, id, 103).await;
    assert_eq!(cmd.members.len(), 2);
    // A request during a running batch leaves membership frozen and advances its token.
    assert_eq!(id, admit(&c, HealthScope::Tv, 104).await);
    publish(&c, &cmd, Ok(vec![None, None]), 105).await.unwrap();
    assert!(matches!(
        read(&c, id).await.unwrap().status,
        CommandStatus::Failed
    ));
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM health_checks WHERE severity IS NOT NULL"
        )
        .await,
        0
    );
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM health_checks WHERE due_at IS NOT NULL"
        )
        .await,
        2
    );
    tick(&c, 106).await;
    let id = active(&c).await.unwrap().unwrap().id;
    let cmd = take(&c, id, 106).await;
    let results = cmd.members.iter().map(|m| warning(m, "first")).collect();
    publish(&c, &cmd, Ok(results), 107).await.unwrap();
    assert_eq!(
        count(&c, "SELECT count(*) FROM health_transitions").await,
        2
    );
    // Only TV is selected. A changed warning payload updates cache without another issue.
    let id = admit(&c, HealthScope::Tv, 108).await;
    let cmd = take(&c, id, 108).await;
    publish(&c, &cmd, Ok(vec![warning(&cmd.members[0], "changed")]), 109)
        .await
        .unwrap();
    assert_eq!(
        count(&c, "SELECT count(*) FROM health_transitions").await,
        2
    );
    let id = admit(&c, HealthScope::Tv, 110).await;
    let cmd = take(&c, id, 110).await;
    publish(&c, &cmd, Ok(vec![None]), 111).await.unwrap();
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM health_transitions WHERE kind='restored' AND message='changed'"
        )
        .await,
        1
    );
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM health_checks WHERE scope='movies' AND severity=2"
        )
        .await,
        1
    );
    // Queued cancellation uses admission ownership, retaining a later configuration marker.
    let id = admit(&c, HealthScope::Tv, 112).await;
    dirty(&c, HealthScope::Tv, 113).await;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await
        .unwrap();
    cancel(&tx, id, 114).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM health_checks WHERE scope='tv' AND pending_reasons>0"
        )
        .await,
        1
    );
    let id = admit(&c, HealthScope::Tv, 115).await;
    let cmd = take(&c, id, 115).await;
    publish(&c, &cmd, Err("check_timeout"), 116).await.unwrap();
    assert!(matches!(
        read(&c, id).await.unwrap().status,
        CommandStatus::RetryWait
    ));
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await
        .unwrap();
    cancel(&tx, id, 117).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM health_checks WHERE scope='tv' AND due_at IS NOT NULL"
        )
        .await,
        0
    );
}
/// Cancelling takes the request back: nothing was evaluated, so nothing failed.
#[tokio::test]
async fn health_cancel_returns_to_the_earlier_result() {
    let (_s, _db, c) = fixture().await;
    init(&c, 100).await;
    let id = admit(&c, HealthScope::All, 101).await;
    let cmd = take(&c, id, 101).await;
    publish(
        &c,
        &cmd,
        Ok(vec![warning(&cmd.members[0], "kept"), None]),
        102,
    )
    .await
    .unwrap();
    const VALID: &str = "SELECT count(*) FROM health_checks WHERE generation=max(observed_generation,coalesce((SELECT v.generation FROM health_valid_generations v WHERE v.scope=health_checks.scope AND v.check_key=health_checks.check_key),0)) AND checked_at=102 AND last_error IS NULL AND pending_reasons=0 AND due_at IS NULL";
    assert_eq!(count(&c, VALID).await, 2);
    let stop = async |id, at| {
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await
            .unwrap();
        cancel(&tx, id, at).await.unwrap();
        tx.commit().await.unwrap();
    };
    // Queued, then running, then queued again: the earlier results stay valid every time.
    stop(admit(&c, HealthScope::All, 103).await, 104).await;
    assert_eq!(count(&c, VALID).await, 2);
    let id = admit(&c, HealthScope::All, 105).await;
    take(&c, id, 106).await;
    stop(id, 107).await;
    assert_eq!(count(&c, VALID).await, 2);
    stop(admit(&c, HealthScope::All, 108).await, 109).await;
    assert_eq!(count(&c, VALID).await, 2);
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM health_checks WHERE severity=2 AND message='kept'"
        )
        .await,
        1
    );
    // Requests combined into one batch each advance the generation.
    admit(&c, HealthScope::All, 109).await;
    admit(&c, HealthScope::All, 109).await;
    stop(admit(&c, HealthScope::All, 109).await, 110).await;
    assert_eq!(count(&c, VALID).await, 2);
    // A changed input makes the result stale, and cancelling later requests cannot revive it.
    dirty(&c, HealthScope::Tv, 110).await;
    for at in [111, 113] {
        stop(admit(&c, HealthScope::All, at).await, at + 1).await;
        assert_eq!(count(&c, VALID).await, 1);
        assert_eq!(
            count(
                &c,
                "SELECT count(*) FROM health_checks WHERE last_error IS NOT NULL"
            )
            .await,
            0
        );
    }
    // An error from a real attempt is still an error after the retry is cancelled.
    let id = admit(&c, HealthScope::Movies, 115).await;
    let cmd = take(&c, id, 115).await;
    publish(&c, &cmd, Err("check_timeout"), 116).await.unwrap();
    stop(id, 117).await;
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM health_checks WHERE scope='movies' AND last_error='check_timeout'"
        )
        .await,
        1
    );
}
#[tokio::test]
async fn health_grace_recheck_restores_previous_payload_and_announces_once() {
    let (_s, _db, c) = fixture().await;
    init(&c, 100).await;
    tick(&c, 100).await;
    let cmd = take(&c, active(&c).await.unwrap().unwrap().id, 100).await;
    publish(
        &c,
        &cmd,
        Ok(cmd.members.iter().map(|m| warning(m, "startup")).collect()),
        101,
    )
    .await
    .unwrap();
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM health_transitions WHERE in_grace=1"
        )
        .await,
        2
    );
    tick(&c, 1000).await;
    let grace = active(&c).await.unwrap().unwrap();
    assert!(grace.is_grace);
    let generations = count(&c, "SELECT sum(generation) FROM health_checks").await;
    tick(&c, 1001).await;
    assert_eq!(
        generations,
        count(&c, "SELECT sum(generation) FROM health_checks").await
    );
    let cmd = take(&c, grace.id, 1001).await;
    let results = cmd
        .members
        .iter()
        .map(|m| {
            if m.identity.scope == HealthScope::Tv {
                None
            } else {
                warning(m, "continuing")
            }
        })
        .collect();
    publish(&c, &cmd, Ok(results), 1002).await.unwrap();
    assert_eq!(lifecycle(&c).await.unwrap().grace_phase, "expired");
    assert_eq!(count(&c,"SELECT count(*) FROM health_transitions WHERE kind='restored' AND in_grace=1 AND message='startup'").await,1);
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM health_transitions WHERE kind='issue' AND in_grace=0"
        )
        .await,
        1
    );
    publish(&c, &cmd, Ok(vec![None, None]), 1003).await.unwrap();
    assert_eq!(
        count(&c, "SELECT count(*) FROM health_transitions").await,
        4
    );
    let id = admit(&c, HealthScope::Movies, 1004).await;
    let cmd = take(&c, id, 1004).await;
    publish(&c, &cmd, Ok(vec![None]), 1005).await.unwrap();
    assert_eq!(count(&c,"SELECT count(*) FROM health_transitions WHERE kind='restored' AND in_grace=0 AND message='continuing'").await,1);
}
#[tokio::test]
async fn health_restart_cancels_old_grace_and_expires_even_if_all_checks_fail() {
    let (_s, _db, c) = fixture().await;
    init(&c, 100).await;
    tick(&c, 1000).await;
    let first = take(&c, active(&c).await.unwrap().unwrap().id, 1000).await;
    assert!(first.is_grace);
    // Restart while the first grace check is still running: a failed grace check is terminal.
    assert!(matches!(
        read(&c, first.id).await.unwrap().status,
        CommandStatus::Running
    ));
    assert_eq!(read(&c, first.id).await.unwrap().attempts, 1);
    let epoch = init(&c, 1010).await;
    assert!(matches!(
        read(&c, first.id).await.unwrap().status,
        CommandStatus::Cancelled
    ));
    assert_eq!(lifecycle(&c).await.unwrap().grace_phase, "pending");
    publish(&c, &first, Ok(vec![None, None]), 1011)
        .await
        .unwrap();
    assert_eq!(
        count(&c, "SELECT count(*) FROM health_transitions").await,
        0
    );
    tick(&c, 1910).await;
    let id = active(&c).await.unwrap().unwrap().id;
    let cmd = take(&c, id, 1910).await;
    assert_eq!(cmd.epoch, epoch);
    publish(&c, &cmd, Err("check_failed"), 1911).await.unwrap();
    assert_eq!(lifecycle(&c).await.unwrap().grace_phase, "expired");
    assert!(matches!(
        read(&c, id).await.unwrap().status,
        CommandStatus::Failed
    ));
    tick(&c, 1942).await;
    assert!(active(&c).await.unwrap().is_some_and(|c| !c.is_grace));
}
#[tokio::test]
async fn health_debounce_rollback_capacity_and_grace_marker_do_not_hotloop() {
    let (_s, _db, c) = fixture().await;
    init(&c, 100).await;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await
        .unwrap();
    mark(
        &tx,
        &selection(&tx, HealthScope::Tv, "1").await.unwrap(),
        CONFIG,
        200,
    )
    .await
    .unwrap();
    tx.rollback().await.unwrap();
    assert_eq!(
        count(&c, "SELECT generation FROM health_checks WHERE scope='tv'").await,
        1
    );
    // Search has no per-target active uniqueness, so this fills the real shared pool.
    c.execute_batch("INSERT INTO series(id,tvdb_id,title,path) VALUES(1,101,'TV','/tv');INSERT INTO seasons(series_id,number,monitored) VALUES(1,1,1);INSERT INTO episodes(id,series_id,season,number,title) VALUES(1,1,1,1,'One');").await.unwrap();
    let indexer = Uuid::new_v4().to_string();
    let client = Uuid::new_v4().to_string();
    c.execute("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint) VALUES(?,'torznab','Indexer',1,1,1,1,'http://127.0.0.1:1/')",[indexer.clone()]).await.unwrap();
    c.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,categories,anime_categories,anime_standard_format_search,remove_year) VALUES(?,'torznab','tv','[5000]','[]',0,NULL)",[indexer.clone()]).await.unwrap();
    c.execute("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint) VALUES(?,'qbittorrent','Client',1,1,1,1,'http://127.0.0.1:1/')",[client.clone()]).await.unwrap();
    c.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority,initial_state,content_layout,sequential_order,first_last_first,add_tags) VALUES(?,'qbittorrent','tv','tv',0,1,'started','default',0,0,0)",[client.clone()]).await.unwrap();
    let captured = serde_json::json!({"media_type":"tv","series_id":1,"episode_id":1,"tvdb_id":101,"title":"Boundary","season":1,"number":1,"series_type":"standard","use_scene_numbering":false}).to_string();
    for _ in 0..1024 {
        c.execute("INSERT INTO search_commands(id,mode,media_type,requested_episode_id,captured_target_json,indexer_id,indexer_revision,client_id,client_revision,next_attempt_at,created_at) VALUES(?,'automatic','tv',1,?,?,1,?,1,9007199254740000,100)", params![Uuid::new_v4().to_string(), captured.clone(), indexer.clone(), client.clone()]).await.unwrap();
    }
    tick(&c, 1000).await;
    let generation_sum = count(&c, "SELECT sum(generation) FROM health_checks").await;
    for at in 1001..1005 {
        tick(&c, at).await;
    }
    assert_eq!(
        generation_sum,
        count(&c, "SELECT sum(generation) FROM health_checks").await
    );
    assert_eq!(
        lifecycle(&c).await.unwrap().schedule_error.as_deref(),
        Some("command_history_full")
    );
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await
        .unwrap();
    let result = manual(
        &tx,
        HealthCommandInput {
            scope: HealthScope::All,
            priority: CommandPriority::Normal,
        },
        1005,
    )
    .await;
    assert!(matches!(
        result,
        Err(Error(StatusCode::TOO_MANY_REQUESTS, "command_history_full"))
    ));
    tx.rollback().await.unwrap();
    assert_eq!(
        generation_sum,
        count(&c, "SELECT sum(generation) FROM health_checks").await
    );
    c.execute("UPDATE search_commands SET status='cancelled',completed_at=1006 WHERE id=(SELECT id FROM search_commands LIMIT 1)",()).await.unwrap();
    tick(&c, 1006).await;
    let id = active(&c).await.unwrap().unwrap().id;
    assert!(read(&c, id).await.unwrap().is_grace);
    assert_eq!(id, admit(&c, HealthScope::All, 1007).await);
    assert_eq!(crate::commands::command_capacity(&c).await.unwrap(), 1024);
}
#[tokio::test]
async fn health_sequence_exhaustion_rolls_back_entire_publication() {
    let (_s, _db, c) = fixture().await;
    init(&c, 100).await;
    tick(&c, 100).await;
    let cmd = take(&c, active(&c).await.unwrap().unwrap().id, 100).await;
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM sqlite_sequence WHERE name='health_transitions'"
        )
        .await,
        1
    );
    // Migration43 preserves even an empty-ring high-water row; update it rather than
    // inserting duplicate sqlite_sequence metadata that no valid migration produces.
    c.execute(
        "UPDATE sqlite_sequence SET seq=? WHERE name='health_transitions'",
        [MAX_INTEGER - 1],
    )
    .await
    .unwrap();
    let result = publish(
        &c,
        &cmd,
        Ok(cmd.members.iter().map(|m| warning(m, "first")).collect()),
        101,
    )
    .await;
    assert!(matches!(
        result,
        Err(Error(_, "health_generation_exhausted"))
    ));
    assert_eq!(
        count(&c, "SELECT count(*) FROM health_transitions").await,
        0
    );
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM health_checks WHERE severity IS NOT NULL"
        )
        .await,
        0
    );
    assert!(matches!(
        read(&c, cmd.id).await.unwrap().status,
        CommandStatus::Running
    ));
    assert_eq!(
        lifecycle(&c).await.unwrap().schedule_error.as_deref(),
        Some("health_invariant")
    );
    recover(&c, 102, "storage_error").await.unwrap();
    assert!(matches!(
        read(&c, cmd.id).await.unwrap().status,
        CommandStatus::RetryWait
    ));
    assert_eq!(
        lifecycle(&c).await.unwrap().schedule_error.as_deref(),
        Some("health_invariant"),
        "Generic recovery must retain the observable exhaustion diagnostic"
    );
    assert_eq!(
        count(&c, "SELECT count(*) FROM health_transitions").await,
        0
    );
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM health_checks WHERE severity IS NOT NULL"
        )
        .await,
        0
    );
}

#[tokio::test]
async fn health_normal_retry_recaptures_epoch_without_expanding_membership() {
    let (_scratch, _db, c) = fixture().await;
    init(&c, 100).await;
    let id = admit(&c, HealthScope::Tv, 101).await;
    let first = take(&c, id, 101).await;
    publish(&c, &first, Err("check_failed"), 102).await.unwrap();
    assert_eq!(id, admit(&c, HealthScope::Movies, 103).await);
    assert_eq!(read(&c, id).await.unwrap().members.len(), 1);
    let new_epoch = init(&c, 110).await;
    let second = take(&c, id, 111).await;
    assert_eq!(second.attempts, 2);
    assert_eq!(second.epoch, new_epoch);
    assert_eq!(second.members.len(), 1);
    // An old callback cannot settle the newly claimed retry, even with the same ID.
    publish(&c, &first, Ok(vec![None]), 112).await.unwrap();
    assert!(matches!(
        read(&c, id).await.unwrap().status,
        CommandStatus::Running
    ));
    publish(&c, &second, Ok(vec![None]), 113).await.unwrap();
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM health_checks WHERE scope='movies' AND pending_reasons>0"
        )
        .await,
        1
    );
    tick(&c, 114).await;
    let next = active(&c).await.unwrap().unwrap();
    assert_ne!(next.id, id);
    assert_eq!(next.members.len(), 1);
    assert_eq!(next.members[0].identity.scope, HealthScope::Movies);
}

#[tokio::test]
async fn health_config_debounce_preserves_immediate_requests_and_grace_cancel_retries() {
    let (_scratch, _db, c) = fixture().await;
    init(&c, 100).await;
    tick(&c, 100).await;
    let cmd = take(&c, active(&c).await.unwrap().unwrap().id, 100).await;
    publish(&c, &cmd, Ok(vec![None, None]), 101).await.unwrap();
    dirty(&c, HealthScope::Tv, 200).await;
    assert_eq!(
        count(&c, "SELECT due_at FROM health_checks WHERE scope='tv'").await,
        205
    );
    dirty(&c, HealthScope::Tv, 203).await;
    assert_eq!(
        count(&c, "SELECT due_at FROM health_checks WHERE scope='tv'").await,
        208
    );
    tick(&c, 207).await;
    assert!(active(&c).await.unwrap().is_none());
    let id = admit(&c, HealthScope::Tv, 207).await;
    dirty(&c, HealthScope::Tv, 208).await;
    assert_eq!(
        count(&c, "SELECT due_at FROM health_checks WHERE scope='tv'").await,
        207
    );
    let cmd = take(&c, id, 208).await;
    publish(&c, &cmd, Ok(vec![None]), 209).await.unwrap();
    tick(&c, 1000).await;
    let grace = active(&c).await.unwrap().unwrap();
    assert!(grace.is_grace);
    dirty(&c, HealthScope::Tv, 1001).await;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await
        .unwrap();
    cancel(&tx, grace.id, 1002).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(lifecycle(&c).await.unwrap().grace_due_at, 1062);
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM health_checks WHERE scope='tv' AND pending_reasons>0"
        )
        .await,
        1
    );
    tick(&c, 1003).await;
    let next = active(&c).await.unwrap().unwrap();
    assert!(!next.is_grace);
    let cmd = take(&c, next.id, 1003).await;
    publish(&c, &cmd, Ok(vec![None]), 1004).await.unwrap();
    tick(&c, 1062).await;
    assert!(active(&c).await.unwrap().unwrap().is_grace);
}

#[tokio::test]
async fn health_owned_probe_cancellation_timeout_and_worker_recovery() {
    let (_scratch, db, c) = fixture().await;
    let db = std::sync::Arc::new(db);
    init(&c, 100).await;
    let entered = std::sync::Arc::new(tokio::sync::Notify::new());
    let signal = entered.clone();
    let remote = axum::Router::new().fallback(move |uri: axum::http::Uri| {
        let signal = signal.clone();
        async move {
            if uri.path().ends_with("webapiVersion") {
                return "2.8.3";
            }
            signal.notify_one();
            std::future::pending::<&'static str>().await
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, remote).await.unwrap() });
    let provider = Uuid::new_v4().to_string();
    c.execute("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint) VALUES(?,'qbittorrent','Health cancellation',1,1,1,1,?)",params![provider.clone(),endpoint]).await.unwrap();
    c.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority,initial_state,content_layout,sequential_order,first_last_first,add_tags) VALUES(?,'qbittorrent','tv','tv',0,1,'started','default',0,0,0)",[provider]).await.unwrap();
    let (_, client) = crate::providers::router_with_refresh(db.clone(), None);
    let id = admit(&c, HealthScope::Tv, 101).await;
    let cmd = take(&c, id, 101).await;
    let mut work = Box::pin(run(&db, &client, cmd));
    tokio::time::timeout(crate::TEST_HANG_DETECTOR,async{tokio::select!{v=&mut work=>panic!("probe completed: {}",v.is_ok()),_=entered.notified()=>{}}}).await.unwrap();
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await
        .unwrap();
    cancel(&tx, id, 102).await.unwrap();
    tx.commit().await.unwrap();
    tokio::time::timeout(Duration::from_secs(2), &mut work)
        .await
        .unwrap()
        .unwrap();
    drop(work);
    assert!(matches!(
        read(&c, id).await.unwrap().status,
        CommandStatus::Cancelled
    ));
    let id = admit(&c, HealthScope::Tv, 103).await;
    let cmd = take(&c, id, 103).await;
    run_with_deadline(&db, &client, cmd, Duration::from_millis(50))
        .await
        .unwrap();
    assert_eq!(
        read(&c, id).await.unwrap().error_code.as_deref(),
        Some("check_timeout")
    );
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM health_checks WHERE severity IS NOT NULL"
        )
        .await,
        0
    );
    let cmd = take(&c, id, 110).await;
    assert!(
        tokio::time::timeout(Duration::from_millis(50), run(&db, &client, cmd))
            .await
            .is_err()
    );
    recover(&c, 111, "storage_error").await.unwrap();
    let recovered = read(&c, id).await.unwrap();
    assert!(matches!(recovered.status, CommandStatus::RetryWait));
    assert_eq!(recovered.attempts, 2);
    assert_eq!(
        count(&c, "SELECT count(*) FROM health_transitions").await,
        0
    );
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn health_unselected_cached_issue_announced_at_grace_without_freshness_claim() {
    let (_scratch, _db, c) = fixture().await;
    init(&c, 100).await;
    let old_epoch = Uuid::new_v4().to_string();
    c.execute("INSERT INTO health_checks(scope,check_key,startup,scheduled,generation,observed_generation,observed_epoch,checked_at,severity,reason,message,wiki_url,compatibility_type) VALUES('system','unselected_fixture',0,0,0,0,?,1,2,'old_issue','old issue payload','https://example.invalid','Fixture')",[old_epoch.clone()]).await.unwrap();
    tick(&c, 1000).await;
    let cmd = take(&c, active(&c).await.unwrap().unwrap().id, 1000).await;
    assert_eq!(cmd.members.len(), 2);
    publish(&c, &cmd, Ok(vec![None, None]), 1001).await.unwrap();
    assert_eq!(count(&c,"SELECT count(*) FROM health_transitions WHERE scope='system' AND in_grace=0 AND kind='issue'").await,1);
    assert_eq!(
        c.query(
            "SELECT observed_epoch FROM health_checks WHERE check_key='unselected_fixture'",
            ()
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get::<String>(0)
        .unwrap(),
        old_epoch
    );
}

#[tokio::test]
async fn health_counter_exhaustion_reports_without_poisoning_shared_worker() {
    let (_scratch, db, c) = fixture().await;
    init(&c, 100).await;
    c.execute("INSERT INTO health_checks(scope,check_key,startup,scheduled,generation,compatibility_type) VALUES('system','exhausted_fixture',1,1,?,'Fixture')",[MAX_INTEGER]).await.unwrap();
    init(&c, 200).await;
    assert_eq!(
        lifecycle(&c).await.unwrap().schedule_error.as_deref(),
        Some("health_invariant")
    );
    let before = count(
        &c,
        "SELECT sum(generation) FROM health_checks WHERE scope!='system'",
    )
    .await;
    tick(&c, 22000).await;
    assert_eq!(
        before,
        count(
            &c,
            "SELECT sum(generation) FROM health_checks WHERE scope!='system'"
        )
        .await
    );
    assert_eq!(lifecycle(&c).await.unwrap().next_scheduled_at, 21700);
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM health_checks WHERE severity IS NOT NULL"
        )
        .await,
        0
    );
    let id = Uuid::new_v4().to_string();
    c.execute("INSERT INTO quality_reset_commands(id,media_type,reset_titles,status,next_attempt_at,created_at) VALUES(?,'tv',0,'queued',0,0)",[id.clone()]).await.unwrap();
    let db = std::sync::Arc::new(db);
    let (_, client) = crate::providers::router_with_refresh(db.clone(), None);
    let runtime = crate::commands::start(db.clone(), client).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let status = c
                .query(
                    "SELECT status FROM quality_reset_commands WHERE id=?",
                    [id.clone()],
                )
                .await
                .unwrap()
                .next()
                .await
                .unwrap()
                .unwrap()
                .get::<String>(0)
                .unwrap();
            if status == "succeeded" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    runtime.shutdown().await;
    assert_eq!(
        lifecycle(&c).await.unwrap().schedule_error.as_deref(),
        Some("health_invariant")
    );
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await
        .unwrap();
    assert!(matches!(
        manual(
            &tx,
            HealthCommandInput {
                scope: HealthScope::All,
                priority: CommandPriority::Normal
            },
            22001
        )
        .await,
        Err(Error(_, "health_generation_exhausted"))
    ));
    tx.rollback().await.unwrap();
}

fn mixed(cmd: &HealthCommand, issue_present: bool) -> Vec<CheckOutcome> {
    cmd.members
        .iter()
        .map(|m| {
            if m.identity.check_key == "download_client_communication" {
                Ok(if issue_present {
                    warning(m, "communication fixture").map(|mut v| {
                        v.severity = HealthSeverity::Error;
                        v.compatibility_type = "DownloadClientCheck".into();
                        v
                    })
                } else {
                    None
                })
            } else if matches!(
                m.identity.check_key.as_str(),
                "download_client_root_folder" | "removed_metadata"
            ) {
                Ok(None)
            } else {
                Err("check_failed")
            }
        })
        .collect()
}

#[tokio::test]
async fn communication_partial_attempts_preserve_failed_payload_and_retry_membership() {
    let (_scratch, _db, c) = fixture_all().await;
    init(&c, 100).await;
    let baseline = admit(&c, HealthScope::All, 100).await;
    let cmd = take(&c, baseline, 100).await;
    publish(
        &c,
        &cmd,
        Ok(cmd
            .members
            .iter()
            .map(|m| {
                if m.identity.check_key == "completed_download_handling" {
                    warning(m, "previous CDH")
                } else {
                    None
                }
            })
            .collect()),
        101,
    )
    .await
    .unwrap();
    let id = admit(&c, HealthScope::All, 102).await;
    for attempt in 1..=3 {
        let cmd = take(&c, id, 110 + attempt * 10).await;
        // Reasoning: registry now contains nine checks per domain (0050 adds indexer_status/indexer_failures); retry must retain all eighteen.
        assert_eq!(cmd.members.len(), 56); // Reasoning: system_health_scope registers installation checks once (64 -> 56).
        assert_eq!(i64::from(cmd.attempts), attempt);
        publish_outcomes(&c, &cmd, mixed(&cmd, attempt != 2), 111 + attempt * 10)
            .await
            .unwrap();
        // Each retry captures every member with nonempty reasons, including successful ones.
        assert_eq!(count(&c,"SELECT count(*) FROM health_checks WHERE check_key='completed_download_handling' AND message='previous CDH' AND last_error='check_failed'").await,2);
        assert_eq!(count(&c,"SELECT count(*) FROM health_checks WHERE check_key='download_client_communication' AND last_error IS NULL").await,2);
        assert_eq!(
            count(
                &c,
                "SELECT count(*) FROM health_checks WHERE pending_reasons>0"
            )
            .await,
            if attempt < 3 { 56 } else { 0 } // Reasoning: system_health_scope registers installation checks once (64 -> 56).
        );
        assert_eq!(
            lifecycle(&c).await.unwrap().last_batch_completed_at,
            Some(101)
        );
        // Replayed callbacks cannot duplicate an already settled attempt.
        publish_outcomes(&c, &cmd, mixed(&cmd, true), 112 + attempt * 10)
            .await
            .unwrap();
    }
    assert!(matches!(
        read(&c, id).await.unwrap().status,
        CommandStatus::Failed
    ));
    let mut rows=c.query("SELECT command_attempt,kind FROM health_transitions WHERE command_id=? AND scope='tv' ORDER BY sequence",[id.to_string()]).await.unwrap();
    for (attempt, kind) in [(1, "issue"), (2, "restored"), (3, "issue")] {
        let row = rows.next().await.unwrap().unwrap();
        assert_eq!(row.get::<i64>(0).unwrap(), attempt);
        assert_eq!(row.get::<String>(1).unwrap(), kind);
    }
    assert!(rows.next().await.unwrap().is_none());
}

#[tokio::test]
async fn communication_partial_grace_announces_and_restores_despite_failed_tv_probe() {
    let (_scratch, db, c) = fixture_all().await;
    let db = std::sync::Arc::new(db);
    escalation_targets(&c).await;
    init(&c, 100).await;
    tick(&c, 1000).await;
    let id = active(&c).await.unwrap().unwrap().id;
    let cmd = take(&c, id, 1000).await;
    assert!(cmd.is_grace);
    let results = cmd
        .members
        .iter()
        .map(|m| match m.identity.check_key.as_str() {
            "completed_download_handling" if m.identity.scope == HealthScope::Tv => {
                Err("check_failed")
            }
            "download_client_communication" => Ok(warning(m, "unreachable")),
            _ => Ok(None),
        })
        .collect();
    publish_outcomes(&c, &cmd, results, 1001).await.unwrap();
    assert_eq!(lifecycle(&c).await.unwrap().grace_phase, "expired");
    assert_eq!(
        count(&c, "SELECT count(*) FROM health_checks WHERE scope='tv' AND check_key='completed_download_handling' AND last_error='check_failed'").await,
        1
    );
    assert_eq!(
        drain_deliveries(&db, &c).await,
        expect(&[
            ("all", "movies", "health_issue", 2),
            ("all", "tv", "health_issue", 2),
        ])
    );
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM health_checks WHERE pending_reasons=1"
        )
        .await,
        56 // Reasoning: system_health_scope registers installation checks once (64 -> 56).
    );
    tick(&c, 1032).await;
    let ordinary = take(&c, active(&c).await.unwrap().unwrap().id, 1032).await;
    assert!(!ordinary.is_grace);
    publish(&c, &ordinary, Ok(vec![None; ordinary.members.len()]), 1033)
        .await
        .unwrap();
    assert_eq!(
        drain_deliveries(&db, &c).await,
        expect(&[
            ("all", "movies", "health_restored", 2),
            ("all", "tv", "health_restored", 2),
        ])
    );
}

#[tokio::test]
// Stale-input settlement deliberately preserves every pending selection for a fresh batch,
// including unchanged members: no part of that invalidated attempt was published.
async fn communication_status_deadline_rollback_and_whole_attempt_invalidation() {
    let (_scratch, _db, c) = fixture_all().await;
    init(&c, 100).await;
    let id = admit(&c, HealthScope::All, 100).await;
    let cmd = take(&c, id, 100).await;
    // Reasoning: the full registry now has twenty members (0051 adds one client backoff check per domain), so every member needs an outcome.
    publish(&c, &cmd, Ok(vec![None; 56]), 101).await.unwrap(); // Reasoning: system_health_scope registers installation checks once (64 -> 56).
    for at in 200..212 {
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await
            .unwrap();
        communication_status_at(&tx, MediaDomain::Tv, at)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(count(&c,"SELECT due_at FROM health_checks WHERE scope='tv' AND check_key='download_client_communication'").await,205);
        tick(&c, at).await;
    }
    let queued = active(&c).await.unwrap().unwrap();
    assert_eq!(queued.created_at, 205);
    assert_eq!(queued.members.len(), 1);
    let generation=count(&c,"SELECT generation FROM health_checks WHERE scope='tv' AND check_key='download_client_communication'").await;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await
        .unwrap();
    communication_status_at(&tx, MediaDomain::Tv, 212)
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    assert_eq!(count(&c,"SELECT generation FROM health_checks WHERE scope='tv' AND check_key='download_client_communication'").await,generation);
    // Coalesce all eight while queued, then change one input while the batch is running.
    assert_eq!(admit(&c, HealthScope::All, 212).await, queued.id);
    let cmd = take(&c, queued.id, 212).await;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await
        .unwrap();
    communication_status_at(&tx, MediaDomain::Tv, 213)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    publish_outcomes(&c, &cmd, mixed(&cmd, true), 214)
        .await
        .unwrap();
    assert_eq!(
        count(&c, "SELECT count(*) FROM health_transitions").await,
        0
    );
    assert_eq!(
        read(&c, cmd.id).await.unwrap().error_code.as_deref(),
        Some("stale_inputs")
    );
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM health_checks WHERE pending_reasons>0"
        )
        .await,
        56 // Reasoning: system_health_scope registers installation checks once (64 -> 56).
    );
}

#[tokio::test]
async fn communication_status_exhaustion_preserves_authoritative_fact_and_reports() {
    let (_scratch, _db, c) = fixture_all().await;
    // Fresh fixture, before membership exists; seed the actual selected key at exhaustion.
    c.execute(
        "DELETE FROM health_checks WHERE scope='tv' AND check_key='download_client_communication'",
        (),
    )
    .await
    .unwrap();
    c.execute("INSERT INTO health_checks(scope,check_key,startup,scheduled,generation,compatibility_type) VALUES('tv','download_client_communication',1,1,?,'DownloadClientCheck')",[MAX_INTEGER]).await.unwrap();
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await
        .unwrap();
    tx.execute("CREATE TABLE status_fact(value INTEGER NOT NULL)", ())
        .await
        .unwrap();
    tx.execute("INSERT INTO status_fact VALUES(1)", ())
        .await
        .unwrap();
    communication_status_at(&tx, MediaDomain::Tv, 200)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(count(&c, "SELECT value FROM status_fact").await, 1);
    assert_eq!(
        lifecycle(&c).await.unwrap().schedule_error.as_deref(),
        Some("health_invariant")
    );
    assert_eq!(count(&c,"SELECT count(*) FROM health_checks WHERE observed_generation IS NOT NULL OR pending_reasons!=0").await,0);
}

async fn communication_client(c: &Connection, endpoint: &str) {
    let provider = Uuid::new_v4().to_string();
    c.execute("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint) VALUES(?,'qbittorrent','Communication fixture',1,1,1,1,?)",params![provider.clone(),endpoint]).await.unwrap();
    for domain in ["tv", "movies"] {
        c.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority,initial_state,content_layout,sequential_order,first_last_first,add_tags) VALUES(?,'qbittorrent',?,?,0,1,'started','default',0,0,0)",params![provider.clone(),domain,domain]).await.unwrap();
    }
}

#[tokio::test]
async fn communication_real_tv_and_all_failure_is_visible_despite_cdh_failure() {
    for scope in [HealthScope::Tv, HealthScope::All] {
        let (_scratch, db, c) = fixture_all().await;
        init(&c, 100).await;
        let remote = axum::Router::new().fallback(|| async { StatusCode::INTERNAL_SERVER_ERROR });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        communication_client(&c, &format!("http://{}", listener.local_addr().unwrap())).await;
        let server = tokio::spawn(async move { axum::serve(listener, remote).await.unwrap() });
        let db = std::sync::Arc::new(db);
        let (_, client) = crate::providers::router_with_refresh(db.clone(), None);
        let id = admit(&c, scope, 100).await;
        let cmd = take(&c, id, 100).await;
        publish(
            &c,
            &cmd,
            Ok(cmd
                .members
                .iter()
                .map(|m| {
                    if m.identity.check_key == "completed_download_handling" {
                        warning(m, "previous")
                    } else {
                        None
                    }
                })
                .collect()),
            101,
        )
        .await
        .unwrap();
        let id = admit(&c, scope, 102).await;
        let cmd = take(&c, id, 102).await;
        run(&db, &client, cmd).await.unwrap();
        assert!(matches!(
            read(&c, id).await.unwrap().status,
            CommandStatus::RetryWait
        ));
        assert_eq!(count(&c,"SELECT count(*) FROM health_checks WHERE check_key='download_client_communication' AND severity=3 AND last_error IS NULL").await,if scope==HealthScope::All {2}else{1});
        assert_eq!(count(&c,"SELECT count(*) FROM health_checks WHERE scope='tv' AND check_key='completed_download_handling' AND message='previous' AND last_error='check_failed'").await,1);
        // Direct probes neither record provider tests nor dirty their own generations.
        assert_eq!(count(&c, "SELECT count(*) FROM provider_tests").await, 0);
        assert_eq!(count(&c,"SELECT count(*) FROM health_checks WHERE generation!=observed_generation AND check_key='download_client_communication' AND observed_generation IS NOT NULL").await,0);
        server.abort();
        let _ = server.await;
    }
}

#[tokio::test]
async fn communication_aggregate_deadline_retains_completed_results_and_releases_probe() {
    let (_scratch, db, c) = fixture_all().await;
    init(&c, 100).await;
    // A later registered fixture is never attempted, so it must not count as failed (#466).
    c.execute("INSERT INTO health_checks(scope,check_key,startup,scheduled,compatibility_type) VALUES('tv','zzz_unvisited_fixture',1,1,'Fixture')",()).await.unwrap();

    let entered = std::sync::Arc::new(tokio::sync::Notify::new());
    let signal = entered.clone();
    let remote = axum::Router::new().fallback(move |uri: axum::http::Uri| {
        let signal = signal.clone();
        async move {
            if uri.path().ends_with("webapiVersion") {
                return "2.8.3";
            }
            if uri.path().ends_with("torrents/info") {
                return "[]";
            }
            signal.notify_one();
            std::future::pending::<&'static str>().await
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    communication_client(&c, &format!("http://{}", listener.local_addr().unwrap())).await;
    let server = tokio::spawn(async move { axum::serve(listener, remote).await.unwrap() });
    let db = std::sync::Arc::new(db);
    let (_, client) = crate::providers::router_with_refresh(db.clone(), None);
    let id = admit(&c, HealthScope::Tv, 101).await;
    let cmd = take(&c, id, 101).await;
    // Shared status probes now finish once at their own timeout. Expire the aggregate clock
    // while the request is pending so the later fixture is demonstrably unvisited.
    let deadline = Duration::from_secs(30);
    let work = run_with_deadline(&db, &client, cmd, deadline);
    tokio::pin!(work);
    tokio::select! {r=&mut work=>panic!("did not reach blocked CDH: {}",r.is_ok()),_=entered.notified()=>{}}
    tokio::time::pause();
    tokio::time::advance(deadline).await;
    tokio::time::resume();
    work.await.unwrap();
    assert_eq!(
        read(&c, id).await.unwrap().error_code.as_deref(),
        Some("check_timeout")
    );
    assert_eq!(count(&c,"SELECT count(*) FROM health_checks WHERE scope='tv' AND check_key='download_client_communication' AND severity=0 AND last_error IS NULL").await,1);
    assert_eq!(count(&c,"SELECT count(*) FROM health_checks WHERE scope='tv' AND check_key='completed_download_handling' AND observed_generation IS NULL AND last_error='check_timeout'").await,1);
    assert_eq!(count(&c,"SELECT count(*) FROM health_checks WHERE check_key='zzz_unvisited_fixture' AND observed_generation IS NULL AND last_error IS NULL AND pending_reasons!=0").await,1);
    // Cancelling the retry keeps it that way.
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await
        .unwrap();
    cancel(&tx, id, 200).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(count(&c,"SELECT count(*) FROM health_checks WHERE check_key='zzz_unvisited_fixture' AND last_error IS NULL AND pending_reasons=0").await,1);
    // The deadline-dropped CDH future releases the same-provider permit.
    assert!(matches!(
        super::detectors::evaluate_communication(&db, &client, MediaDomain::Tv).await,
        Ok(None)
    ));
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn communication_partial_settlement_rollback_and_new_generation_cancel() {
    let (_scratch, _db, c) = fixture_all().await;
    init(&c, 100).await;
    let id = admit(&c, HealthScope::All, 100).await;
    let first = take(&c, id, 100).await;
    let mut invalid = mixed(&first, true);
    // Late storage failure must roll back an earlier completed member and its transition.
    // Select the last communication payload explicitly: the newer root member is OK.
    let last_communication = first
        .members
        .iter()
        .rposition(|m| m.identity.check_key == "download_client_communication")
        .unwrap();
    invalid
        .get_mut(last_communication)
        .unwrap()
        .as_mut()
        .unwrap()
        .as_mut()
        .unwrap()
        .message = "x".repeat(4097);
    assert!(publish_outcomes(&c, &first, invalid, 101).await.is_err());
    assert_eq!(
        count(&c, "SELECT count(*) FROM health_transitions").await,
        0
    );
    assert_eq!(count(&c,"SELECT count(*) FROM health_checks WHERE observed_generation IS NOT NULL OR last_error IS NOT NULL").await,0);
    assert!(matches!(
        read(&c, id).await.unwrap().status,
        CommandStatus::Running
    ));
    publish_outcomes(&c, &first, mixed(&first, true), 102)
        .await
        .unwrap();
    // A new TV request belongs to a later generation and cannot be cancelled with old admission.
    assert_eq!(admit(&c, HealthScope::Tv, 103).await, id);
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await
        .unwrap();
    cancel(&tx, id, 104).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM health_checks WHERE scope='tv' AND pending_reasons>0"
        )
        .await,
        21 // Reasoning: system_health_scope leaves only the checks that can differ for TV.
    );
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM health_checks WHERE scope='movies' AND pending_reasons>0"
        )
        .await,
        0
    );
    publish_outcomes(&c, &first, mixed(&first, false), 105)
        .await
        .unwrap();
    assert_eq!(count(&c,"SELECT count(*) FROM health_checks WHERE check_key='download_client_communication' AND severity=3").await,2);
    assert_eq!(
        count(&c, "SELECT count(*) FROM health_transitions").await,
        2
    );
    tick(&c, 106).await;
    let next = active(&c).await.unwrap().unwrap();
    assert_ne!(next.id, id);
    assert_eq!(next.members.len(), 21); // Reasoning: system_health_scope leaves only the checks that can differ for TV.
    assert!(
        next.members
            .iter()
            .all(|m| m.identity.scope == HealthScope::Tv)
    );
}

fn removed_identity(scope: HealthScope) -> HealthIdentity {
    HealthIdentity {
        scope,
        check_key: "removed_metadata".into(),
    }
}

#[tokio::test]
async fn removed_metadata_counts_library_owners_and_bounds_snapshot_messages() {
    let (_scratch, db, c) = fixture_all().await;
    c.execute_batch("INSERT INTO series(id,title,path,monitored,status) VALUES(1,'Missing source','/tv1',0,'deleted'),(2,'Unknown','/tv2',0,NULL); INSERT INTO movie_metadata(id,title,status) VALUES(1,'Orphan','deleted'),(2,'Library movie','deleted'),(3,'Unknown',NULL); INSERT INTO movies(id,metadata_id,path,monitored) VALUES(1,2,'/movie1',0),(2,3,'/movie2',0);").await.unwrap();
    for (scope, title, source, compatibility) in [
        (
            HealthScope::Tv,
            "Missing source",
            "TVDB",
            "RemovedSeriesCheck",
        ),
        (
            HealthScope::Movies,
            "Library movie",
            "TMDb",
            "RemovedMovieCheck",
        ),
    ] {
        let issue = removed_metadata::evaluate(&db, &removed_identity(scope))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(issue.severity, HealthSeverity::Error);
        assert!(issue.reason.ends_with("_single"));
        assert_eq!(issue.compatibility_type, compatibility);
        assert!(issue.message.starts_with("1 library"));
        assert!(issue.message.contains(title));
        assert!(issue.message.contains(&format!("{source} ID unavailable")));
        assert!(!issue.message.contains("Orphan"));
        assert!(!issue.message.contains("Unknown"));
    }
    c.execute_batch("INSERT INTO movie_metadata(id,tmdb_id,title,status) VALUES(4,404,'Second movie','deleted'); INSERT INTO movies(id,metadata_id,path,monitored) VALUES(4,4,'/movie4',0);").await.unwrap();
    let multiple = removed_metadata::evaluate(&db, &removed_identity(HealthScope::Movies))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(multiple.reason, "removed_movie_multiple");
    assert!(multiple.message.starts_with("2 library movies"));
    assert!(multiple.message.contains("TMDb ID 404"));
    assert!(
        multiple.message.find("Library movie").unwrap()
            < multiple.message.find("Second movie").unwrap()
    );
    c.execute("DELETE FROM movies WHERE id=4", ())
        .await
        .unwrap();
    c.execute(
        "UPDATE series SET title=? WHERE id=1",
        ["\0hidden title suffix"],
    )
    .await
    .unwrap();
    let nul = removed_metadata::evaluate(&db, &removed_identity(HealthScope::Tv))
        .await
        .unwrap()
        .unwrap();
    assert!(nul.message.contains("(untitled) [title truncated]"));
    assert!(!nul.message.contains('\0'));
    // Huge direct/snapshot data is projected to <=161 characters by SQL, then clipped by bytes.
    let huge = format!("\n{}\tTAIL", "🦀".repeat(100_000));
    for id in 3..=20 {
        c.execute("INSERT INTO series(id,tvdb_id,title,path,status,monitored) VALUES(?,?,?,?, 'deleted',0)",params![id, 1000+id, huge.clone(),format!("/tv{id}")]).await.unwrap();
    }
    let issue = removed_metadata::evaluate(&db, &removed_identity(HealthScope::Tv))
        .await
        .unwrap()
        .unwrap();
    assert!(issue.message.starts_with("19 library series"));
    assert_eq!(issue.reason, "removed_series_multiple");
    assert!(issue.message.contains("3 additional titles omitted"));
    assert!(issue.message.contains("[title truncated]"));
    assert!(issue.message.contains("TVDB ID 1017"));
    assert!(!issue.message.contains("TVDB ID 1018"));
    assert!(!issue.message.chars().any(char::is_control));
    assert!(issue.message.len() <= 4096);
    c.execute("DELETE FROM movies WHERE metadata_id=2", ())
        .await
        .unwrap();
    assert!(
        removed_metadata::evaluate(&db, &removed_identity(HealthScope::Movies))
            .await
            .unwrap()
            .is_none()
    );
    // A failed database read must not become an empty, healthy observation.
    c.execute("ALTER TABLE series RENAME TO series_unavailable", ())
        .await
        .unwrap();
    assert_eq!(
        removed_metadata::evaluate(&db, &removed_identity(HealthScope::Tv))
            .await
            .unwrap_err(),
        "storage_error"
    );
}

async fn removed_outcomes(db: &Database, cmd: &HealthCommand) -> Vec<CheckOutcome> {
    let mut outcomes = Vec::new();
    for member in &cmd.members {
        outcomes.push(if member.identity.check_key == "removed_metadata" {
            removed_metadata::evaluate(db, &member.identity).await
        } else {
            Ok(None)
        });
    }
    outcomes
}

#[tokio::test]
async fn removed_metadata_rejects_stale_healthy_and_error_snapshots_and_rolls_back() {
    let (_scratch, db, c) = fixture_all().await;
    c.execute_batch("INSERT INTO series(id,tvdb_id,title,path,status) VALUES(1,101,'TV original','/tv','continuing'); INSERT INTO movie_metadata(id,tmdb_id,title,status) VALUES(1,202,'Movie original','released'); INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'/movie');").await.unwrap();
    init(&c, 100).await;
    let first = take(&c, admit(&c, HealthScope::All, 100).await, 100).await;
    let healthy = removed_outcomes(&db, &first).await;
    c.execute_batch(
        "UPDATE series SET status='deleted'; UPDATE movie_metadata SET status='deleted';",
    )
    .await
    .unwrap();
    publish_outcomes(&c, &first, healthy, 101).await.unwrap();
    assert_eq!(
        read(&c, first.id).await.unwrap().error_code.as_deref(),
        Some("stale_inputs")
    );
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM health_checks WHERE observed_generation IS NOT NULL"
        )
        .await,
        0
    );
    let current = take(&c, admit(&c, HealthScope::All, 102).await, 102).await;
    let errors = removed_outcomes(&db, &current).await;
    publish_outcomes(&c, &current, errors, 103).await.unwrap();
    assert_eq!(count(&c,"SELECT count(*) FROM health_checks WHERE check_key='removed_metadata' AND severity=3 AND observed_generation=generation").await,2);
    let stale = take(&c, admit(&c, HealthScope::All, 104).await, 104).await;
    let old_errors = removed_outcomes(&db, &stale).await;
    c.execute_batch("UPDATE series SET title='TV restored',status='continuing'; UPDATE movie_metadata SET title='Movie restored',status='released';").await.unwrap();
    publish_outcomes(&c, &stale, old_errors, 105).await.unwrap();
    assert_eq!(
        read(&c, stale.id).await.unwrap().error_code.as_deref(),
        Some("stale_inputs")
    );
    assert_eq!(count(&c,"SELECT count(*) FROM health_checks WHERE check_key='removed_metadata' AND severity=3 AND observed_generation<generation").await,2);
    let restored = take(&c, admit(&c, HealthScope::All, 106).await, 106).await;
    // Fail the final command settlement, after health rows/transitions were written.
    c.execute_batch("CREATE TRIGGER reject_health_settlement BEFORE UPDATE OF status ON health_commands WHEN NEW.status='succeeded' BEGIN SELECT RAISE(ABORT,'fixture late settlement'); END;").await.unwrap();
    assert!(
        publish_outcomes(&c, &restored, removed_outcomes(&db, &restored).await, 107)
            .await
            .is_err()
    );
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM health_transitions WHERE kind='restored'"
        )
        .await,
        0
    );
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM health_checks WHERE check_key='removed_metadata' AND severity=3"
        )
        .await,
        2
    );
    c.execute("DROP TRIGGER reject_health_settlement", ())
        .await
        .unwrap();
    publish_outcomes(&c, &restored, removed_outcomes(&db, &restored).await, 108)
        .await
        .unwrap();
    assert_eq!(count(&c,"SELECT count(*) FROM health_checks WHERE check_key='removed_metadata' AND severity=0 AND observed_generation=generation").await,2);
    assert_eq!(count(&c,"SELECT count(*) FROM health_transitions WHERE kind='restored' AND (message LIKE '%TV original%' OR message LIKE '%Movie original%')").await,2);
    // Source mutation rollback restores the exact generation along with authoritative status.
    let generation = count(
        &c,
        "SELECT generation FROM health_checks WHERE scope='tv' AND check_key='removed_metadata'",
    )
    .await;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await
        .unwrap();
    tx.execute("UPDATE series SET status='deleted'", ())
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    assert_eq!(
        count(
            &c,
            "SELECT generation FROM health_checks WHERE scope='tv' AND check_key='removed_metadata'"
        )
        .await,
        generation
    );
    assert!(
        removed_metadata::evaluate(&db, &removed_identity(HealthScope::Tv))
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn removed_metadata_scheduled_dispatch_and_invalid_identity_preserve_prior_issue() {
    let (_scratch, db, c) = fixture_all().await;
    let db = std::sync::Arc::new(db);
    let (_, client) = crate::providers::router_with_refresh(db.clone(), None);
    c.execute_batch("INSERT INTO series(id,tvdb_id,title,path,status,monitored) VALUES(1,101,'Original TV','/tv','deleted',0); INSERT INTO movie_metadata(id,tmdb_id,title,status) VALUES(1,202,'Original movie','deleted'); INSERT INTO movies(id,metadata_id,path,monitored) VALUES(1,1,'/movie',0);").await.unwrap();
    init(&c, 100).await;
    // Exercise the actual dispatcher on startup and the existing six-hour sweep.
    for timestamp in [100, 21700] {
        tick(&c, timestamp).await;
        let queued = active(&c).await.unwrap().unwrap();
        let cmd = take(&c, queued.id, timestamp).await;
        let mut results = Vec::new();
        for member in &cmd.members {
            if timestamp == 21700 {
                // SQLite joins the overdue startup grace recheck, but never the six-hour schedule.
                let reasons = member.captured_reasons.unwrap();
                assert_eq!(
                    reasons & SCHEDULED != 0,
                    member.identity.check_key != "sqlite_version"
                );
                assert_ne!(reasons & GRACE, 0);
            }
            results.push(
                evaluate(&db, &client, member, &deployment::Probes::default())
                    .await
                    .0,
            );
        }
        publish_outcomes(&c, &cmd, results, timestamp + 1)
            .await
            .unwrap();
        assert_eq!(count(&c,"SELECT count(*) FROM health_checks WHERE check_key='removed_metadata' AND severity=3 AND last_error IS NULL AND observed_generation=generation").await,2);
    }
    // SQLite's affinity/check semantics can admit nonnumeric text. Never decode it as
    // a native-ID fallback or fabricate a healthy observation; retain the last snapshot.
    c.execute_batch(
        "UPDATE series SET tvdb_id='invalid'; UPDATE movie_metadata SET tmdb_id='invalid';",
    )
    .await
    .unwrap();
    let cmd = take(&c, admit(&c, HealthScope::All, 21702).await, 21702).await;
    let results = removed_outcomes(&db, &cmd).await;
    for (member, result) in cmd.members.iter().zip(&results) {
        if member.identity.check_key == "removed_metadata" {
            assert_eq!(result.as_ref().unwrap_err(), &"check_failed");
        }
    }
    publish_outcomes(&c, &cmd, results, 21703).await.unwrap();
    assert_eq!(count(&c,"SELECT count(*) FROM health_checks WHERE check_key='removed_metadata' AND severity=3 AND last_error='check_failed' AND observed_generation<generation AND (message LIKE '%TVDB ID 101%' OR message LIKE '%TMDb ID 202%')").await,2);
    // Corrupt legacy nonpositive IDs also fail; constraints are bypassed only on this
    // fixture connection to exercise defensive reading of an old/imported database.
    c.execute_batch("PRAGMA ignore_check_constraints=ON; UPDATE series SET tvdb_id=0; UPDATE movie_metadata SET tmdb_id=-1; PRAGMA ignore_check_constraints=OFF;").await.unwrap();
    for scope in [HealthScope::Tv, HealthScope::Movies] {
        assert_eq!(
            removed_metadata::evaluate(&db, &removed_identity(scope))
                .await
                .unwrap_err(),
            "check_failed"
        );
    }
}

// This policy marker uses all eighteen actual migration seeds (0050 adds two backoff checks per domain), independent of the
// historical lifecycle fixtures above. No detector or worker dispatch is exercised.
async fn indexer_marker_state(c: &Connection) -> Vec<(String, String, i64, i64, Option<i64>)> {
    let mut rows = c.query("SELECT scope,check_key,generation,pending_reasons,due_at FROM health_checks ORDER BY scope,check_key", ()).await.unwrap();
    let mut state = Vec::new();
    while let Some(row) = rows.next().await.unwrap() {
        state.push((
            row.get(0).unwrap(),
            row.get(1).unwrap(),
            row.get(2).unwrap(),
            row.get(3).unwrap(),
            row.get(4).unwrap(),
        ));
    }
    state
}

#[tokio::test]
async fn indexer_configuration_marker_is_scoped_transactional_and_debounced() {
    let (_scratch, _db, c) = fixture_all().await;
    let initial = indexer_marker_state(&c).await;
    assert_eq!(initial.len(), 56); // Reasoning: system_health_scope registers installation checks once (64 -> 56).
    for media in [MediaDomain::Tv, MediaDomain::Movies] {
        assert!(indexer_configuration_changed(&c, media).await.is_err());
    }
    assert_eq!(indexer_marker_state(&c).await, initial);
    for (media, scope) in [(MediaDomain::Tv, "tv"), (MediaDomain::Movies, "movies")] {
        let before = indexer_marker_state(&c).await;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await
            .unwrap();
        indexer_configuration_changed(&tx, media).await.unwrap();
        tx.rollback().await.unwrap();
        assert_eq!(indexer_marker_state(&c).await, before);

        let earliest = now().unwrap() + 5;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await
            .unwrap();
        indexer_configuration_changed(&tx, media).await.unwrap();
        tx.commit().await.unwrap();
        let latest = now().unwrap() + 5;
        let after = indexer_marker_state(&c).await;
        for (prior, current) in before.iter().zip(&after) {
            if current.0 == scope
                && matches!(
                    current.1.as_str(),
                    "indexer_search"
                        | "indexer_rss"
                        | "indexer_status"
                        | "indexer_failures"
                        | "jackett_all"
                )
            {
                assert_eq!(current.2, prior.2 + 1);
                assert_eq!(current.3, CONFIG);
                assert!((earliest..=latest).contains(&current.4.unwrap()));
            } else {
                // Includes the other indexer domain and both CDH/communication domains.
                assert_eq!(current, prior);
            }
        }
    }
}

#[tokio::test]
async fn indexer_configuration_exhaustion_preflights_all_keys_and_rolls_back_authority() {
    for media in [MediaDomain::Tv, MediaDomain::Movies] {
        let (_scratch, _db, c) = fixture_all().await;
        let scope = match media {
            MediaDomain::Tv => "tv",
            MediaDomain::Movies => "movies",
        };
        // Exhaust the second sorted key: the first must not be dirtied before failure.
        c.execute(
            "DELETE FROM health_checks WHERE scope=? AND check_key='indexer_search'",
            [scope],
        )
        .await
        .unwrap();
        c.execute("INSERT INTO health_checks(scope,check_key,startup,scheduled,generation,compatibility_type) VALUES(?,'indexer_search',1,1,?,'IndexerSearchCheck')", params![scope, MAX_INTEGER]).await.unwrap();
        c.execute(
            "CREATE TABLE indexer_policy_fact(value INTEGER NOT NULL)",
            (),
        )
        .await
        .unwrap();
        c.execute("INSERT INTO indexer_policy_fact VALUES(0)", ())
            .await
            .unwrap();
        let before = indexer_marker_state(&c).await;
        assert_eq!(before.len(), 56); // Reasoning: system_health_scope registers installation checks once (64 -> 56).
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await
            .unwrap();
        tx.execute("UPDATE indexer_policy_fact SET value=1", ())
            .await
            .unwrap();
        let error = indexer_configuration_changed(&tx, media).await.unwrap_err();
        assert_eq!(error.0, StatusCode::CONFLICT);
        assert_eq!(error.1, "health_generation_exhausted");
        assert_eq!(indexer_marker_state(&tx).await, before);
        tx.rollback().await.unwrap();
        assert_eq!(count(&c, "SELECT value FROM indexer_policy_fact").await, 0);
        assert_eq!(indexer_marker_state(&c).await, before);
    }
}

// Local capability-gap evaluator: reads storage only; eligibility matches command admission.
#[tokio::test]
async fn indexer_capability_gaps_are_reported_per_domain_from_eligible_scopes() {
    let (_scratch, db, c) = fixture_all().await;
    let id = |scope, key: &str| HealthIdentity {
        scope,
        check_key: key.into(),
    };
    let reason = |scope, key: &'static str| {
        let (db, identity) = (&db, id(scope, key));
        async move {
            indexers::evaluate(db, &identity)
                .await
                .unwrap()
                .map(|v| (v.severity, v.reason, v.compatibility_type))
        }
    };
    // Search absence warns even when nothing is configured. RSS absence independently errors.
    for scope in [HealthScope::Tv, HealthScope::Movies] {
        let (severity, reason_text, _) = reason(scope, "indexer_search").await.unwrap();
        assert_eq!(severity, HealthSeverity::Warning);
        assert_eq!(reason_text, "indexers_none_enabled");
        let (severity, reason_text, _) = reason(scope, "indexer_rss").await.unwrap();
        assert_eq!(severity, HealthSeverity::Error);
        assert_eq!(reason_text, "indexer_rss_unavailable");
    }
    // A TV-only indexer with every operation off, a disabled indexer and a client never make Movies eligible.
    c.execute_batch("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint) VALUES('aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa','torznab','A',1,1,1,1,'http://127.0.0.1:1/'),('bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb','newznab','B',0,1,1,1,'http://127.0.0.1:1/'),('cccccccc-cccc-4ccc-8ccc-cccccccccccc','qbittorrent','C',1,1,1,1,'http://127.0.0.1:1/');
        INSERT INTO provider_scopes(provider_id,implementation,media_type,categories,anime_categories,anime_standard_format_search,remove_year,enable_rss,enable_automatic_search,enable_interactive_search) VALUES('aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa','torznab','tv','[5000]','[]',0,NULL,0,0,0);").await.unwrap();
    // Automatic takes precedence over the simultaneous interactive gap.
    let (severity, reason_text, _) = reason(HealthScope::Tv, "indexer_search").await.unwrap();
    assert_eq!(severity, HealthSeverity::Warning);
    assert_eq!(reason_text, "indexer_automatic_search_unavailable");
    assert_eq!(
        reason(HealthScope::Tv, "indexer_rss").await.unwrap().1,
        "indexer_rss_unavailable"
    );
    assert_eq!(
        reason(HealthScope::Movies, "indexer_search")
            .await
            .unwrap()
            .1,
        "indexers_none_enabled"
    );
    // Interactive-only gap is a Warning; enabling it plus RSS clears both checks.
    c.execute(
        "UPDATE provider_scopes SET enable_automatic_search=1 WHERE provider_id='aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa'",
        (),
    )
    .await
    .unwrap();
    let (severity, reason_text, compat) = reason(HealthScope::Tv, "indexer_search").await.unwrap();
    assert_eq!(
        (severity, reason_text.as_str(), compat.as_str()),
        (
            HealthSeverity::Warning,
            "indexer_interactive_search_unavailable",
            "IndexerSearchCheck"
        )
    );
    c.execute(
        "UPDATE provider_scopes SET enable_interactive_search=1,enable_rss=1 WHERE provider_id='aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa'",
        (),
    )
    .await
    .unwrap();
    assert!(reason(HealthScope::Tv, "indexer_search").await.is_none());
    // Reasoning: since #332 a feed that no client can serve is reported. The client has no TV yet.
    assert_eq!(
        reason(HealthScope::Tv, "indexer_rss").await.unwrap().1,
        "indexer_rss_unread"
    );
    client_scope(&c, "cccccccc-cccc-4ccc-8ccc-cccccccccccc", "tv").await;
    assert!(reason(HealthScope::Tv, "indexer_rss").await.is_none());
    // Unknown keys and non-library scopes are check failures, never a healthy result.
    assert!(
        indexers::evaluate(&db, &id(HealthScope::Tv, "other"))
            .await
            .is_err()
    );
    assert!(
        indexers::evaluate(&db, &id(HealthScope::System, "indexer_rss"))
            .await
            .is_err()
    );
    // The API path is part of the saved endpoint. A Torznab aggregate only
    // matters while some operation can use this exact domain scope.
    let db = std::sync::Arc::new(db);
    let (_, client) = crate::providers::router_with_refresh(db.clone(), None);
    c.execute("UPDATE providers SET endpoint='https://example.invalid/prefix/Torznab/All/API',revision=revision+1 WHERE name='A'", ()).await.unwrap();
    let jackett = id(HealthScope::Tv, "jackett_all");
    assert!(
        discovery::evaluate(&db, &client, &jackett)
            .await
            .unwrap()
            .is_some()
    );
    c.execute("UPDATE provider_scopes SET enable_automatic_search=0,enable_interactive_search=0,enable_rss=0 WHERE media_type='tv'", ()).await.unwrap();
    assert!(
        discovery::evaluate(&db, &client, &jackett)
            .await
            .unwrap()
            .is_none()
    );
}

// Binding marker tests retain all eighteen migration seeds (Reasoning: 0050 raises the
// registry from eighteen to twenty; every sibling check is still compared so a stray marker fails).
#[tokio::test]
async fn indexer_client_marker_scoped_transaction_and_rollback() {
    let (_scratch, _db, c) = fixture_all().await;
    let initial = indexer_marker_state(&c).await;
    assert_eq!(initial.len(), 56); // Reasoning: system_health_scope registers installation checks once (64 -> 56).
    for media in [MediaDomain::Tv, MediaDomain::Movies] {
        assert!(
            indexer_client_configuration_changed(&c, media)
                .await
                .is_err()
        );
    }
    assert_eq!(indexer_marker_state(&c).await, initial);
    for (media, scope) in [(MediaDomain::Tv, "tv"), (MediaDomain::Movies, "movies")] {
        let before = indexer_marker_state(&c).await;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await
            .unwrap();
        indexer_client_configuration_changed(&tx, media)
            .await
            .unwrap();
        tx.rollback().await.unwrap();
        assert_eq!(indexer_marker_state(&c).await, before);
        let earliest = now().unwrap() + 5;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await
            .unwrap();
        indexer_client_configuration_changed(&tx, media)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let latest = now().unwrap() + 5;
        let after = indexer_marker_state(&c).await;
        let mut marked = 0;
        for (prior, current) in before.iter().zip(&after) {
            if current.0 == scope && current.1 == "indexer_download_client" {
                marked += 1;
                assert_eq!(current.2, prior.2 + 1);
                assert_eq!(current.3, CONFIG);
                assert!((earliest..=latest).contains(&current.4.unwrap()));
            } else {
                // Other domain, capability, CDH and communication checks remain exactly unchanged.
                assert_eq!(current, prior);
            }
        }
        assert_eq!(marked, 1);
    }
    assert_eq!(count(&c,"SELECT count(*) FROM health_checks WHERE observed_generation IS NOT NULL OR severity IS NOT NULL OR last_error IS NOT NULL").await,0);
}

#[tokio::test]
async fn indexer_client_marker_repeated_save_debounces_but_retains_earlier_other_work() {
    let (_scratch, _db, c) = fixture_all().await;
    for (media, scope) in [(MediaDomain::Tv, "tv"), (MediaDomain::Movies, "movies")] {
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await
            .unwrap();
        indexer_client_configuration_changed(&tx, media)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        for extra_reason in [0, STARTUP, SCHEDULED] {
            // Age only the owned test's pending deadline, avoiding sleeps or timing races.
            let old_due = now().unwrap() - 10;
            c.execute("UPDATE health_checks SET pending_reasons=?,due_at=? WHERE scope=? AND check_key='indexer_download_client'",params![CONFIG|extra_reason,old_due,scope]).await.unwrap();
            let before = indexer_marker_state(&c).await;
            let earliest = now().unwrap() + 5;
            let tx = c
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .await
                .unwrap();
            indexer_client_configuration_changed(&tx, media)
                .await
                .unwrap();
            tx.commit().await.unwrap();
            let latest = now().unwrap() + 5;
            for (prior, current) in before.iter().zip(indexer_marker_state(&c).await.iter()) {
                if current.0 == scope && current.1 == "indexer_download_client" {
                    assert_eq!(current.2, prior.2 + 1);
                    assert_eq!(current.3, CONFIG | extra_reason);
                    if extra_reason == 0 {
                        assert!((earliest..=latest).contains(&current.4.unwrap()));
                    } else {
                        assert_eq!(
                            current.4,
                            Some(old_due),
                            "configuration cannot postpone earlier independent work"
                        );
                    }
                } else {
                    assert_eq!(current, prior);
                }
            }
        }
    }
}

#[tokio::test]
async fn indexer_client_marker_exhaustion_rolls_back_binding_authority() {
    for (media, scope) in [(MediaDomain::Tv, "tv"), (MediaDomain::Movies, "movies")] {
        let (_scratch, _db, c) = fixture_all().await;
        let id = Uuid::new_v4().to_string();
        c.execute("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint) VALUES(?,'torznab','binding fixture',1,1,1,1,'http://127.0.0.1:9')",[id.clone()]).await.unwrap();
        c.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,categories,anime_categories,anime_standard_format_search,remove_year) VALUES(?,'torznab',?,'[5000]','[]',?,?)",params![id.clone(),scope,(scope=="tv").then_some(0),(scope=="movies").then_some(0)]).await.unwrap();
        // No memberships exist; seed the real class at its allowed maximum.
        c.execute(
            "DELETE FROM health_checks WHERE scope=? AND check_key='indexer_download_client'",
            [scope],
        )
        .await
        .unwrap();
        c.execute("INSERT INTO health_checks(scope,check_key,startup,scheduled,generation,compatibility_type) VALUES(?,'indexer_download_client',1,1,?,'IndexerDownloadClientCheck')",params![scope,MAX_INTEGER]).await.unwrap();
        let before = indexer_marker_state(&c).await;
        assert_eq!(before.len(), 56); // Reasoning: system_health_scope registers installation checks once (64 -> 56).
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await
            .unwrap();
        tx.execute(
            "UPDATE providers SET revision=revision+1 WHERE id=?",
            [id.clone()],
        )
        .await
        .unwrap();
        tx.execute(
            "UPDATE provider_scopes SET download_client_id=? WHERE provider_id=?",
            params![Uuid::new_v4().to_string(), id.clone()],
        )
        .await
        .unwrap();
        let error = indexer_client_configuration_changed(&tx, media)
            .await
            .unwrap_err();
        assert_eq!(error.0, StatusCode::CONFLICT);
        assert_eq!(error.1, "health_generation_exhausted");
        assert_eq!(indexer_marker_state(&tx).await, before);
        tx.rollback().await.unwrap();
        assert_eq!(indexer_marker_state(&c).await, before);
        assert_eq!(
            count(
                &c,
                "SELECT count(*) FROM provider_scopes WHERE download_client_id IS NOT NULL"
            )
            .await,
            0
        );
        assert_eq!(count(&c, "SELECT revision FROM providers").await, 1);
    }
}

async fn backoff_provider(c: &Connection) -> String {
    let id = Uuid::new_v4().to_string();
    c.execute("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint) VALUES(?,'torznab','Backoff fixture',1,1,1,1,'https://example.invalid')",[id.as_str()]).await.unwrap();
    for media in ["tv", "movies"] {
        c.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,categories,anime_categories,anime_standard_format_search,remove_year) VALUES(?,'torznab',?,'[5000]','[]',?,?)",params![id.as_str(),media,if media=="tv"{Some(0)}else{None},if media=="movies"{Some(0)}else{None}]).await.unwrap();
    }
    id
}
/// A client for the indexers' releases. Without one, `indexer_rss` reports a feed that nothing reads.
async fn torrent_client(c: &Connection) {
    let id = Uuid::new_v4().to_string();
    c.execute("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint) VALUES(?,'qbittorrent','Client fixture',1,1,1,1,'http://127.0.0.1:1/')",[id.as_str()]).await.unwrap();
    for media in ["tv", "movies"] {
        client_scope(c, &id, media).await;
    }
}
async fn client_scope(c: &Connection, id: &str, media: &str) {
    c.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,category,recent_priority,older_priority,initial_state,content_layout,sequential_order,first_last_first,add_tags) VALUES(?1,'qbittorrent',?2,?2,0,0,'started','default',0,0,0)",params![id,media]).await.unwrap();
}
async fn backoff_fact(c: &Connection, id: &str, media: &str, initial: i64, until: i64) {
    c.execute("INSERT INTO indexer_status(provider_id,media_type,config_revision,failure_count,initial_failure_at,last_failure_at,disabled_until,next_health_at) VALUES(?,?,1,3,?,?,?,?)",params![id,media,initial,initial,until,until.min(initial+21600)]).await.unwrap();
}
fn backoff_identity(scope: HealthScope, persistent: bool) -> HealthIdentity {
    HealthIdentity {
        scope,
        check_key: if persistent {
            "indexer_failures"
        } else {
            "indexer_status"
        }
        .into(),
    }
}
#[tokio::test]
async fn indexer_backoff_health_distinguishes_recent_persistent_and_expired_both_domains() {
    let (_scratch, db, c) = fixture_all().await;
    let first = backoff_provider(&c).await;
    for (scope, media) in [(HealthScope::Tv, "tv"), (HealthScope::Movies, "movies")] {
        let recent = backoff_identity(scope, false);
        let persistent = backoff_identity(scope, true);
        assert!(
            indexers::evaluate_status(&db, &recent, 101)
                .await
                .unwrap()
                .is_none()
        );
        backoff_fact(&c, &first, media, 100, 30000).await;
        let issue = indexers::evaluate_status(&db, &recent, 101)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(issue.severity, HealthSeverity::Error);
        assert_eq!(issue.reason, "indexers_temporary_backoff");
        assert!(issue.message.contains("Test succeeds"));
        assert!(issue.message.contains("Backoff fixture"));
        assert!(
            indexers::evaluate_status(&db, &persistent, 21699)
                .await
                .unwrap()
                .is_none()
        );
        // Both comparisons are inclusive. A single blocked source triggers both
        // errors at six hours, and only the persistent error one second later.
        assert_eq!(
            indexers::evaluate_status(&db, &recent, 21700)
                .await
                .unwrap()
                .unwrap()
                .severity,
            HealthSeverity::Error
        );
        assert!(
            indexers::evaluate_status(&db, &recent, 21701)
                .await
                .unwrap()
                .is_none()
        );
        let issue = indexers::evaluate_status(&db, &persistent, 21700)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(issue.severity, HealthSeverity::Error);
        assert_eq!(issue.reason, "indexers_persistent_failures");
        assert!(issue.message.contains("Backoff fixture"));
        assert_eq!(issue.compatibility_type, "IndexerLongTermStatusCheck");
        assert!(
            indexers::evaluate_status(&db, &persistent, 30000)
                .await
                .unwrap()
                .is_none()
        );
    }
    let second = backoff_provider(&c).await;
    // Immediately after the overlap, neither age category includes every indexer.
    for (scope, media) in [(HealthScope::Tv, "tv"), (HealthScope::Movies, "movies")] {
        backoff_fact(&c, &second, media, 21699, 30000).await;
        for persistent in [false, true] {
            assert_eq!(
                indexers::evaluate_status(&db, &backoff_identity(scope, persistent), 21701)
                    .await
                    .unwrap()
                    .unwrap()
                    .severity,
                HealthSeverity::Warning
            );
        }
    }
    // Only active operations participate; RSS-only remains eligible, all flags off does not.
    c.execute("UPDATE provider_scopes SET enable_rss=0,enable_automatic_search=0,enable_interactive_search=0 WHERE provider_id=?",[second.as_str()]).await.unwrap();
    c.execute("UPDATE provider_scopes SET enable_automatic_search=0,enable_interactive_search=0 WHERE provider_id=?",[first.as_str()]).await.unwrap();
    for scope in [HealthScope::Tv, HealthScope::Movies] {
        assert_eq!(
            indexers::evaluate_status(&db, &backoff_identity(scope, true), 21700)
                .await
                .unwrap()
                .unwrap()
                .severity,
            HealthSeverity::Error
        );
        assert!(
            indexers::evaluate_status(&db, &backoff_identity(scope, false), 21701)
                .await
                .unwrap()
                .is_none()
        );
    }
    // A healthy RSS feed counts toward the enabled set despite its lack of search.
    let feed = Uuid::new_v4().to_string();
    c.execute("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint) VALUES(?,'torrentrss','Active feed',1,1,1,1,'https://example.invalid/feed')", [feed.as_str()]).await.unwrap();
    for scope in [HealthScope::Tv, HealthScope::Movies] {
        c.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,enable_rss,enable_automatic_search,enable_interactive_search) VALUES(?,'torrentrss',?,1,0,0)", params![feed.as_str(),scope.text()]).await.unwrap();
        let issue = indexers::evaluate_status(&db, &backoff_identity(scope, true), 21701)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(issue.severity, HealthSeverity::Warning);
        assert!(issue.message.starts_with("1 of 2"));
    }
    c.execute(
        "UPDATE providers SET enabled=0,revision=revision+1 WHERE id=?",
        [first.as_str()],
    )
    .await
    .unwrap();
    assert_eq!(count(&c, "SELECT count(*) FROM indexer_status").await, 2);
    for scope in [HealthScope::Tv, HealthScope::Movies] {
        assert!(
            indexers::evaluate_status(&db, &backoff_identity(scope, true), 21700)
                .await
                .unwrap()
                .is_none()
        );
    }
}

async fn backoff_result(db: &Database, identity: &HealthIdentity, at: i64) -> Option<HealthIssue> {
    match identity.check_key.as_str() {
        "indexer_search" | "indexer_rss" => indexers::evaluate_at(db, identity, at).await.unwrap(),
        _ => indexers::evaluate_status(db, identity, at).await.unwrap(),
    }
}

#[tokio::test]
async fn operation_backoff_uses_only_eligible_sources_per_domain() {
    let (_scratch, db, c) = fixture_all().await;
    torrent_client(&c).await;
    let first = backoff_provider(&c).await;
    let second = backoff_provider(&c).await;
    for (scope, media) in [(HealthScope::Tv, "tv"), (HealthScope::Movies, "movies")] {
        let key = |check: &str| HealthIdentity {
            scope,
            check_key: check.into(),
        };
        let search = key("indexer_search");
        let rss = key("indexer_rss");
        assert!(backoff_result(&db, &search, 101).await.is_none());
        backoff_fact(&c, &first, media, 100, 200).await;
        // The healthy interactive-only provider cannot satisfy automatic or RSS work.
        c.execute("UPDATE provider_scopes SET enable_automatic_search=0,enable_rss=0 WHERE provider_id=? AND media_type=?",params![second.as_str(),media]).await.unwrap();
        for (id, reason) in [
            (&search, "indexer_automatic_search_backoff"),
            (&rss, "indexer_rss_backoff"),
        ] {
            let issue = backoff_result(&db, id, 199).await.unwrap();
            assert_eq!(issue.reason, reason);
            assert_eq!(issue.severity, HealthSeverity::Warning);
            assert!(backoff_result(&db, id, 200).await.is_none());
        }
        c.execute("UPDATE provider_scopes SET enable_automatic_search=1,enable_interactive_search=0 WHERE provider_id=? AND media_type=?",params![second.as_str(),media]).await.unwrap();
        assert!(backoff_result(&db, &search, 101).await.is_none());
        assert!(backoff_result(&db, &rss, 101).await.is_some());
        c.execute(
            "UPDATE provider_scopes SET enable_rss=1 WHERE provider_id=? AND media_type=?",
            params![second.as_str(), media],
        )
        .await
        .unwrap();
        assert!(backoff_result(&db, &rss, 101).await.is_none());
    }
}

#[tokio::test]
async fn indexer_backoff_boundaries_invalidate_once_and_restore_after_cancel_restart() {
    let (_scratch, db, c) = fixture_all().await;
    c.execute(
        "DELETE FROM health_checks WHERE check_key NOT IN ('indexer_status','indexer_failures','indexer_search','indexer_rss')",
        (),
    )
    .await
    .unwrap();
    torrent_client(&c).await;
    let provider = backoff_provider(&c).await;
    for media in ["tv", "movies"] {
        backoff_fact(&c, &provider, media, 100, 30000).await;
    }
    init(&c, 101).await;
    let id = admit(&c, HealthScope::All, 101).await;
    let cmd = take(&c, id, 101).await;
    let mut results = Vec::new();
    for member in &cmd.members {
        results.push(backoff_result(&db, &member.identity, 101).await);
    }
    publish(&c, &cmd, Ok(results), 101).await.unwrap();
    assert_eq!(
        count(&c, "SELECT count(*) FROM health_checks WHERE severity=3").await,
        2
    );
    // Isolate the backoff timer from the independent six-hour scheduled-health marker.
    c.execute(
        "UPDATE health_lifecycle SET next_scheduled_at=50000 WHERE id=1",
        (),
    )
    .await
    .unwrap();
    let before = indexer_marker_state(&c).await;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await
        .unwrap();
    indexer_status_expiry(&tx, 21700).await.unwrap();
    tx.rollback().await.unwrap();
    assert_eq!(indexer_marker_state(&c).await, before);
    tick(&c, 21700).await;
    // Recheck once at the end of the inclusive overlap, then only at retry expiry.
    assert_eq!(
        count(&c, "SELECT min(next_health_at) FROM indexer_status").await,
        21701
    );
    let overlap = indexer_marker_state(&c).await;
    tick(&c, 21700).await;
    assert_eq!(indexer_marker_state(&c).await, overlap);
    tick(&c, 21701).await;
    assert_eq!(
        count(&c, "SELECT min(next_health_at) FROM indexer_status").await,
        30000
    );
    let marked = indexer_marker_state(&c).await;
    assert_ne!(marked, overlap);
    tick(&c, 21701).await;
    assert_eq!(indexer_marker_state(&c).await, marked);
    // Cancelled health work must not consume the remaining expiry timer.
    let active = active(&c).await.unwrap().unwrap();
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await
        .unwrap();
    cancel(&tx, active.id, 21702).await.unwrap();
    tx.commit().await.unwrap();
    init(&c, 29999).await;
    tick(&c, 30000).await;
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM indexer_status WHERE next_health_at IS NULL"
        )
        .await,
        2
    );
    assert_eq!(
        count(&c, "SELECT sum(failure_count) FROM indexer_status").await,
        6
    );
    let pending = super::active(&c).await.unwrap().unwrap();
    let cmd = take(&c, pending.id, 30000).await;
    let mut results = Vec::new();
    for member in &cmd.members {
        results.push(backoff_result(&db, &member.identity, 30000).await);
    }
    publish(&c, &cmd, Ok(results), 30000).await.unwrap();
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM health_checks WHERE severity=0 AND observed_generation=generation"
        )
        .await,
        8 // Four affected checks per domain return to healthy at expiry.
    );
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM health_transitions WHERE kind='restored'"
        )
        .await,
        6 // Both operation warnings and the recent outage resolve in each domain.
    );
    let after = indexer_marker_state(&c).await;
    tick(&c, 30001).await;
    assert_eq!(indexer_marker_state(&c).await, after);
}

#[tokio::test]
async fn indexer_backoff_status_mutation_fences_publication_and_preserves_due_time() {
    let (_scratch, _db, c) = fixture_all().await;
    c.execute(
        "DELETE FROM health_checks WHERE check_key NOT IN ('indexer_status','indexer_failures','indexer_search','indexer_rss')",
        (),
    )
    .await
    .unwrap();
    init(&c, 100).await;
    let id = admit(&c, HealthScope::All, 100).await;
    let cmd = take(&c, id, 100).await;
    assert!(indexer_status_at(&c, HealthScope::Tv, 101).await.is_err());
    for timestamp in [101, 102] {
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await
            .unwrap();
        assert!(
            indexer_status_at(&tx, HealthScope::Tv, timestamp)
                .await
                .unwrap()
        );
        tx.commit().await.unwrap();
    }
    assert_eq!(
        count(&c, "SELECT min(due_at) FROM health_checks WHERE scope='tv'").await,
        100
    );
    publish(&c, &cmd, Ok(vec![None; cmd.members.len()]), 103)
        .await
        .unwrap();
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM health_checks WHERE observed_generation IS NOT NULL"
        )
        .await,
        0
    );
    assert_eq!(
        read(&c, id).await.unwrap().error_code.as_deref(),
        Some("stale_inputs")
    );
}

#[tokio::test]
async fn indexer_backoff_exhausted_health_generation_retains_authority_and_expiry() {
    let (_scratch, _db, c) = fixture_all().await;
    let provider = backoff_provider(&c).await;
    backoff_fact(&c, &provider, "tv", 100, 200).await;
    c.execute(
        "DELETE FROM health_checks WHERE scope='tv' AND check_key='indexer_status'",
        (),
    )
    .await
    .unwrap();
    c.execute("INSERT INTO health_checks(scope,check_key,startup,scheduled,generation,compatibility_type) VALUES('tv','indexer_status',1,1,?,'IndexerStatusCheck')",[MAX_INTEGER]).await.unwrap();
    let before = indexer_marker_state(&c).await;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await
        .unwrap();
    indexer_status_changed(&tx, MediaDomain::Tv).await.unwrap();
    indexer_status_expiry(&tx, 200).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(indexer_marker_state(&c).await, before);
    assert_eq!(
        count(&c, "SELECT next_health_at FROM indexer_status").await,
        200
    );
    assert_eq!(
        count(&c, "SELECT failure_count FROM indexer_status").await,
        3
    );
    assert_eq!(
        lifecycle(&c).await.unwrap().schedule_error.as_deref(),
        Some("health_invariant")
    );
}

fn client_backoff_identity(scope: HealthScope) -> HealthIdentity {
    HealthIdentity {
        scope,
        check_key: "download_client_backoff".into(),
    }
}
async fn client_backoff_facts(c: &Connection, until: i64) {
    c.execute("INSERT INTO download_client_status(provider_id,media_type,config_revision,escalation_level,initial_failure_at,last_failure_at,disabled_until,next_health_at) SELECT p.id,s.media_type,p.revision,1,100,150,?1,?1 FROM providers p JOIN provider_scopes s ON s.provider_id=p.id WHERE p.implementation='qbittorrent'",[until]).await.unwrap();
}
#[tokio::test]
async fn client_backoff_health_counts_domains_enabled_clients_and_exact_expiry() {
    let (_scratch, _db, c) = fixture_all().await;
    for scope in [HealthScope::Tv, HealthScope::Movies] {
        assert!(
            client_backoff::evaluate(&c, &client_backoff_identity(scope), 200)
                .await
                .unwrap()
                .is_none()
        );
    }
    communication_client(&c, "https://private.example.invalid").await;
    client_backoff_facts(&c, 300).await;
    communication_client(&c, "https://healthy.example.invalid").await;
    for scope in [HealthScope::Tv, HealthScope::Movies] {
        let issue = client_backoff::evaluate(&c, &client_backoff_identity(scope), 299)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(issue.severity, HealthSeverity::Warning);
        assert!(!issue.message.contains("example.invalid"));
        assert!(issue.message.contains("Communication fixture"));
        assert_eq!(issue.compatibility_type, "DownloadClientStatusCheck");
        assert!(
            client_backoff::evaluate(&c, &client_backoff_identity(scope), 300)
                .await
                .unwrap()
                .is_none()
        );
    }
    c.execute(
        "UPDATE providers SET enabled=0,revision=revision+1 WHERE endpoint='https://healthy.example.invalid'",
        (),
    )
    .await
    .unwrap();
    for scope in [HealthScope::Tv, HealthScope::Movies] {
        assert_eq!(
            client_backoff::evaluate(&c, &client_backoff_identity(scope), 299)
                .await
                .unwrap()
                .unwrap()
                .severity,
            HealthSeverity::Error
        );
    }
    c.execute("UPDATE download_client_status SET disabled_until=NULL,next_health_at=NULL WHERE media_type='tv'",()).await.unwrap();
    assert!(
        client_backoff::evaluate(&c, &client_backoff_identity(HealthScope::Tv), 200)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        client_backoff::evaluate(&c, &client_backoff_identity(HealthScope::Movies), 200)
            .await
            .unwrap()
            .is_some()
    );
}
#[tokio::test]
async fn client_backoff_expiry_rejects_stale_publication_and_survives_rollback() {
    let (_scratch, _db, c) = fixture_all().await;
    c.execute(
        // All five unblocked-status consumers must be invalidated in each domain.
        "DELETE FROM health_checks WHERE check_key NOT IN ('download_client_backoff','download_client_root_folder','remote_path_mapping','download_client_automatic_removal','download_client_sorting')",
        (),
    )
    .await
    .unwrap();
    communication_client(&c, "https://example.invalid").await;
    client_backoff_facts(&c, 200).await;
    init(&c, 100).await;
    let id = admit(&c, HealthScope::All, 100).await;
    let cmd = take(&c, id, 100).await;
    let results = vec![None; cmd.members.len()];
    assert_eq!(results.len(), 10);
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await
        .unwrap();
    client_backoff_expiry(&tx, 200).await.unwrap();
    tx.rollback().await.unwrap();
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM download_client_status WHERE next_health_at=200"
        )
        .await,
        2
    );
    publish(&c, &cmd, Ok(results), 200).await.unwrap();
    assert_eq!(
        read(&c, id).await.unwrap().error_code.as_deref(),
        Some("stale_inputs")
    );
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM health_checks WHERE severity IS NOT NULL"
        )
        .await,
        0
    );
    assert_eq!(count(&c,"SELECT count(*) FROM download_client_status WHERE next_health_at IS NULL AND escalation_level=1").await,2);
    let before = count(&c, "SELECT sum(generation) FROM health_checks").await;
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await
        .unwrap();
    client_backoff_expiry(&tx, 201).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        count(&c, "SELECT sum(generation) FROM health_checks").await,
        before
    );
    let next = admit(&c, HealthScope::All, 201).await;
    let cmd = take(&c, next, 201).await;
    publish(&c, &cmd, Ok(vec![None; cmd.members.len()]), 201)
        .await
        .unwrap();
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM health_checks WHERE severity=0 AND checked_at=201"
        )
        .await,
        10
    );
}
#[tokio::test]
async fn client_backoff_marker_exhaustion_preserves_authority_and_expiry() {
    let (_scratch, _db, c) = fixture_all().await;
    communication_client(&c, "https://example.invalid").await;
    client_backoff_facts(&c, 200).await;
    // Seed exhaustion before membership exists; normal updates must advance only one generation.
    c.execute(
        "DELETE FROM health_checks WHERE check_key='download_client_backoff'",
        (),
    )
    .await
    .unwrap();
    for scope in ["tv", "movies"] {
        c.execute("INSERT INTO health_checks(scope,check_key,startup,scheduled,generation,compatibility_type) VALUES(?,'download_client_backoff',1,1,9007199254740991,'DownloadClientStatusCheck')",[scope]).await.unwrap();
    }
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await
        .unwrap();
    client_backoff_changed(&tx, MediaDomain::Tv).await.unwrap();
    client_backoff_expiry(&tx, 200).await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(count(&c,"SELECT count(*) FROM download_client_status WHERE next_health_at=200 AND escalation_level=1").await,2);
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM health_lifecycle WHERE schedule_error='health_invariant'"
        )
        .await,
        1
    );
    assert!(client_backoff_changed(&c, MediaDomain::Tv).await.is_err());
}

#[tokio::test]
async fn client_backoff_publication_settles_from_fresh_outcomes() {
    let (_scratch, _db, c) = fixture_all().await;
    c.execute(
        "DELETE FROM health_checks WHERE check_key!='download_client_backoff'",
        (),
    )
    .await
    .unwrap();
    init(&c, 100).await;
    let id = admit(&c, HealthScope::All, 100).await;
    let cmd = take(&c, id, 100).await;
    // A previous failed read is superseded by the authoritative transaction-time local read.
    publish_outcomes(
        &c,
        &cmd,
        vec![Err("check_timeout"), Err("check_timeout")],
        101,
    )
    .await
    .unwrap();
    assert!(matches!(
        read(&c, id).await.unwrap().status,
        CommandStatus::Succeeded
    ));
    assert_eq!(count(&c,"SELECT count(*) FROM health_checks WHERE severity=0 AND last_error IS NULL AND due_at IS NULL").await,2);
}

#[tokio::test]
async fn communication_cooldown_defers_config_recheck_to_cooldown_boundary() {
    let (_scratch, _db, c) = fixture_all().await;
    init(&c, 100).await;
    let baseline = admit(&c, HealthScope::All, 100).await;
    let cmd = take(&c, baseline, 100).await;
    publish(
        &c,
        &cmd,
        Ok(cmd.members.iter().map(|_| None).collect()),
        101,
    )
    .await
    .unwrap();
    let tx = c
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await
        .unwrap();
    communication_status_at(&tx, MediaDomain::Tv, 200)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    tick(&c, 205).await;
    let id = active(&c).await.unwrap().unwrap().id;
    let cmd = take(&c, id, 205).await;
    assert!(!cmd.is_grace);
    let outcomes = cmd.members.iter().map(|_| Err(PROVIDER_COOLDOWN)).collect();
    let cooldowns = cmd.members.iter().map(|_| Some(600)).collect();
    publish_deferred(&c, &cmd, outcomes, cooldowns, 206)
        .await
        .unwrap();
    let command = read(&c, id).await.unwrap();
    // Retrying cannot dispatch inside a cooldown: settle at once instead of burning attempts.
    assert!(matches!(command.status, CommandStatus::Failed));
    assert_eq!(command.attempts, 1);
    // The internal cooldown code never reaches persisted, CHECK-constrained columns.
    assert_eq!(command.error_code.as_deref(), Some("check_failed"));
    assert_eq!(count(&c,"SELECT count(*) FROM health_checks WHERE scope='tv' AND check_key='download_client_communication' AND last_error='check_failed' AND pending_reasons=8").await,1);
    // The CONFIG recheck is re-armed at the cached cooldown boundary, not dropped.
    assert_eq!(count(&c,"SELECT due_at FROM health_checks WHERE scope='tv' AND check_key='download_client_communication'").await,806);
    tick(&c, 805).await;
    assert!(active(&c).await.unwrap().is_none());
    tick(&c, 806).await;
    let next = take(&c, active(&c).await.unwrap().unwrap().id, 806).await;
    assert!(
        next.members
            .iter()
            .any(|m| m.identity.check_key == "download_client_communication")
    );
    // A cooldown without its deadline is an ordinary failure and keeps the retry budget.
    let outcomes = next
        .members
        .iter()
        .map(|_| Err(PROVIDER_COOLDOWN))
        .collect();
    let cooldowns = next.members.iter().map(|_| None).collect();
    publish_deferred(&c, &next, outcomes, cooldowns, 807)
        .await
        .unwrap();
    assert!(matches!(
        read(&c, next.id).await.unwrap().status,
        CommandStatus::RetryWait
    ));
}

#[tokio::test]
async fn communication_cooldown_keeps_scheduled_marker_without_deferring_grace() {
    let (_scratch, _db, c) = fixture_all().await;
    init(&c, 100).await;
    // Grace batch: only the communication checks hit a 600s cooldown.
    tick(&c, 1000).await;
    let grace = take(&c, active(&c).await.unwrap().unwrap().id, 1000).await;
    assert!(grace.is_grace);
    let comm = |m: &HealthMember| m.identity.check_key == "download_client_communication";
    let outcomes = grace
        .members
        .iter()
        .map(|m| {
            if comm(m) {
                Err(PROVIDER_COOLDOWN)
            } else {
                Ok(None)
            }
        })
        .collect();
    let cooldowns = grace
        .members
        .iter()
        .map(|m| comm(m).then_some(600))
        .collect();
    publish_deferred(&c, &grace, outcomes, cooldowns, 1001)
        .await
        .unwrap();
    assert!(matches!(
        read(&c, grace.id).await.unwrap().status,
        CommandStatus::Failed
    ));
    assert_eq!(lifecycle(&c).await.unwrap().grace_phase, "expired");
    // Scheduled-only marker: a cooldown keeps it pending until the boundary.
    c.execute("UPDATE health_checks SET pending_reasons=2,due_at=1700 WHERE scope='tv' AND check_key='download_client_communication'",()).await.unwrap();
    tick(&c, 1700).await;
    let scheduled = take(&c, active(&c).await.unwrap().unwrap().id, 1700).await;
    assert!(!scheduled.is_grace);
    let outcomes = scheduled
        .members
        .iter()
        .map(|m| {
            if comm(m) {
                Err(PROVIDER_COOLDOWN)
            } else {
                Ok(None)
            }
        })
        .collect();
    let cooldowns = scheduled
        .members
        .iter()
        .map(|m| comm(m).then_some(300))
        .collect();
    publish_deferred(&c, &scheduled, outcomes, cooldowns, 1701)
        .await
        .unwrap();
    assert_eq!(count(&c,"SELECT count(*) FROM health_checks WHERE scope='tv' AND check_key='download_client_communication' AND pending_reasons=2 AND due_at=2001").await,1);
}

#[path = "library_tests.rs"]
mod library_tests;

// Issue #78: severity escalation of a still-unhealthy check is a durable issue transition that
// reaches targets which exclude warnings. Two real notification targets per domain observe
// capture (trigger) and fan-out (`Dispatcher::fan_out`/`matching`); nothing is sent.
const ALL_TARGET: &str = "00000000-0000-4000-8000-0000000000a1";
const ERROR_TARGET: &str = "00000000-0000-4000-8000-0000000000e1";
async fn escalation_targets(c: &Connection) {
    c.execute_batch(&format!(
        "INSERT INTO notifications(id,name,implementation,settings_json,created_at,updated_at) VALUES('{ALL_TARGET}','warnings included','webhook','{{}}',1,1),('{ERROR_TARGET}','errors only','webhook','{{}}',1,1);
        INSERT INTO notification_scopes(notification_id,media_type,on_health_issue,on_health_restored,include_health_warnings) VALUES
         ('{ALL_TARGET}','tv',1,1,1),('{ALL_TARGET}','movies',1,1,1),('{ERROR_TARGET}','tv',1,1,0),('{ERROR_TARGET}','movies',1,1,0);"
    ))
    .await
    .unwrap();
}
/// Fans out captured events and drains the resulting deliveries as sorted
/// `(target, domain, event kind, severity)` rows.
async fn drain_deliveries(
    db: &std::sync::Arc<Database>,
    c: &Connection,
) -> Vec<(&'static str, String, String, i64)> {
    crate::notifications::dispatcher::Dispatcher::new(
        db.clone(),
        None,
        crate::notifications::transport::Transport::new().unwrap(),
    )
    .fan_out()
    .await
    .unwrap();
    let mut rows = c
        .query(
            "SELECT d.notification_id,d.media_type,e.kind,json_extract(e.payload_json,'$.severity') FROM notification_deliveries d JOIN notification_events e ON e.sequence=d.event_sequence ORDER BY d.notification_id,d.media_type,e.sequence",
            (),
        )
        .await
        .unwrap();
    let mut out = Vec::new();
    while let Some(r) = rows.next().await.unwrap() {
        let target = if r.get::<String>(0).unwrap() == ALL_TARGET {
            "all"
        } else {
            "errors"
        };
        out.push((
            target,
            r.get::<String>(1).unwrap(),
            r.get::<String>(2).unwrap(),
            r.get::<i64>(3).unwrap(),
        ));
    }
    c.execute("DELETE FROM notification_deliveries", ())
        .await
        .unwrap();
    out
}
/// #466: a check that moved to System keeps notifying only the connections it always notified.
#[tokio::test]
async fn system_checks_keep_the_notification_audience_they_had() {
    let (_s, db, c) = fixture_all().await;
    let db = std::sync::Arc::new(db);
    c.execute_batch(&format!(
        "INSERT INTO notifications(id,name,implementation,settings_json,created_at,updated_at) VALUES('{ALL_TARGET}','TV','webhook','{{}}',1,1),('{ERROR_TARGET}','movies','webhook','{{}}',1,1);
        INSERT INTO notification_scopes(notification_id,media_type,on_health_issue,on_health_restored,include_health_warnings) VALUES('{ALL_TARGET}','tv',1,1,1),('{ERROR_TARGET}','movies',1,1,1);"
    ))
    .await
    .unwrap();
    for (key, expected) in [
        ("release_branch", &["movies"][..]),
        ("sqlite_version", &["movies"]),
        ("password_reset_token", &["tv"]),
        ("system_time", &["tv", "movies"]),
    ] {
        for kind in ["health_issue", "health_restored"] {
            c.execute(
                "INSERT INTO notification_events(kind,scope,payload_json,created_at) VALUES(?,'system',json_object('check_key',?,'severity',3,'message','x'),1)",
                params![kind, key],
            )
            .await
            .unwrap();
            let told: Vec<_> = drain_deliveries(&db, &c)
                .await
                .into_iter()
                .map(|(_, media, ..)| media)
                .collect();
            assert_eq!(told, expected, "{key} {kind}");
        }
    }
}
fn observed(
    cmd: &HealthCommand,
    tv: Option<HealthSeverity>,
    movies: Option<HealthSeverity>,
    text: &str,
) -> Vec<Option<HealthIssue>> {
    cmd.members
        .iter()
        .map(|m| {
            let severity = if m.identity.scope == HealthScope::Tv {
                tv
            } else {
                movies
            };
            severity.and_then(|severity| {
                warning(m, text).map(|mut v| {
                    v.severity = severity;
                    v
                })
            })
        })
        .collect()
}
/// One complete manual batch over both domains.
async fn batch(
    c: &Connection,
    at: i64,
    tv: Option<HealthSeverity>,
    movies: Option<HealthSeverity>,
    text: &str,
) {
    let id = admit(c, HealthScope::All, at).await;
    let cmd = take(c, id, at).await;
    publish(c, &cmd, Ok(observed(&cmd, tv, movies, text)), at + 1)
        .await
        .unwrap();
    assert!(matches!(
        read(c, id).await.unwrap().status,
        CommandStatus::Succeeded
    ));
}
async fn transition_count(c: &Connection) -> i64 {
    count(c, "SELECT count(*) FROM health_transitions").await
}
fn expect(rows: &[(&'static str, &str, &str, i64)]) -> Vec<(&'static str, String, String, i64)> {
    rows.iter()
        .map(|&(t, d, k, s)| (t, d.to_owned(), k.to_owned(), s))
        .collect()
}

#[tokio::test]
async fn health_escalation_is_announced_once_and_reaches_error_only_targets() {
    use HealthSeverity::{Error as Err3, Warning as Warn2};
    let (_s, db, c) = fixture().await;
    let db = std::sync::Arc::new(db);
    escalation_targets(&c).await;

    // Startup grace: the first warning and its escalation are recorded in grace only.
    init(&c, 100).await;
    tick(&c, 100).await;
    let cmd = take(&c, active(&c).await.unwrap().unwrap().id, 100).await;
    publish(
        &c,
        &cmd,
        Ok(observed(&cmd, Some(Warn2), Some(Warn2), "startup")),
        101,
    )
    .await
    .unwrap();
    batch(&c, 102, Some(Err3), Some(Err3), "startup").await;
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM health_transitions WHERE kind='issue' AND in_grace=1 AND severity=3"
        )
        .await,
        2,
        "grace escalation is a recorded transition per domain"
    );
    assert_eq!(transition_count(&c).await, 4);
    assert_eq!(
        count(&c, "SELECT count(*) FROM notification_events").await,
        0
    );
    // The grace recheck repeats the error: no further escalation, one announcement per domain.
    tick(&c, 1000).await;
    let grace = active(&c).await.unwrap().unwrap();
    assert!(grace.is_grace);
    let cmd = take(&c, grace.id, 1001).await;
    publish(
        &c,
        &cmd,
        Ok(observed(&cmd, Some(Err3), Some(Err3), "startup")),
        1002,
    )
    .await
    .unwrap();
    assert_eq!(lifecycle(&c).await.unwrap().grace_phase, "expired");
    assert_eq!(transition_count(&c).await, 6);
    assert_eq!(
        drain_deliveries(&db, &c).await,
        expect(&[
            ("all", "movies", "health_issue", 3),
            ("all", "tv", "health_issue", 3),
            ("errors", "movies", "health_issue", 3),
            ("errors", "tv", "health_issue", 3),
        ])
    );
    batch(&c, 1010, None, None, "").await;
    assert_eq!(drain_deliveries(&db, &c).await.len(), 4, "restored errors");

    // healthy -> warning: only the warning-enabled target, in both domains.
    let before = transition_count(&c).await;
    batch(&c, 1020, Some(Warn2), Some(Warn2), "warning").await;
    assert_eq!(transition_count(&c).await, before + 2);
    assert_eq!(
        drain_deliveries(&db, &c).await,
        expect(&[
            ("all", "movies", "health_issue", 2),
            ("all", "tv", "health_issue", 2),
        ])
    );
    // Repeated and message-only warnings stay silent.
    batch(&c, 1030, Some(Warn2), Some(Warn2), "warning").await;
    batch(&c, 1040, Some(Warn2), Some(Warn2), "warning, new text").await;
    assert_eq!(transition_count(&c).await, before + 2);
    assert!(drain_deliveries(&db, &c).await.is_empty());

    // warning -> error in TV only: one durable issue reaching both TV targets; movies untouched.
    batch(&c, 1050, Some(Err3), Some(Warn2), "error").await;
    assert_eq!(transition_count(&c).await, before + 3);
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM health_transitions WHERE kind='issue' AND in_grace=0 AND severity=3 AND scope='tv' AND message='error'"
        )
        .await,
        1
    );
    assert_eq!(
        drain_deliveries(&db, &c).await,
        expect(&[
            ("all", "tv", "health_issue", 3),
            ("errors", "tv", "health_issue", 3)
        ])
    );
    // Then the movies escalation, while TV repeats its error unchanged.
    batch(&c, 1060, Some(Err3), Some(Err3), "error").await;
    assert_eq!(transition_count(&c).await, before + 4);
    assert_eq!(
        drain_deliveries(&db, &c).await,
        expect(&[
            ("all", "movies", "health_issue", 3),
            ("errors", "movies", "health_issue", 3),
        ])
    );
    // Repeated identical and message-only errors do not spam deliveries.
    batch(&c, 1070, Some(Err3), Some(Err3), "error").await;
    batch(&c, 1080, Some(Err3), Some(Err3), "error, new text").await;
    assert_eq!(transition_count(&c).await, before + 4);
    assert!(drain_deliveries(&db, &c).await.is_empty());
    // error -> healthy: the restore carries the error severity, so both targets hear of it.
    batch(&c, 1090, None, None, "").await;
    assert_eq!(
        drain_deliveries(&db, &c).await,
        expect(&[
            ("all", "movies", "health_restored", 3),
            ("all", "tv", "health_restored", 3),
            ("errors", "movies", "health_restored", 3),
            ("errors", "tv", "health_restored", 3),
        ])
    );

    // Downgrade (documented): error -> warning is silent, and the later restore carries the
    // current warning severity, so the errors-only target is not told of that restore.
    batch(&c, 1100, Some(Err3), None, "error").await;
    assert_eq!(drain_deliveries(&db, &c).await.len(), 2);
    let before = transition_count(&c).await;
    batch(&c, 1110, Some(Warn2), None, "downgraded").await;
    assert_eq!(transition_count(&c).await, before);
    assert!(drain_deliveries(&db, &c).await.is_empty());
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM health_checks WHERE scope='tv' AND severity=2 AND message='downgraded'"
        )
        .await,
        1
    );
    batch(&c, 1120, None, None, "").await;
    assert_eq!(
        drain_deliveries(&db, &c).await,
        expect(&[("all", "tv", "health_restored", 2)])
    );
}

#[tokio::test]
async fn health_escalation_rollback_and_retry_publish_exactly_once() {
    use HealthSeverity::{Error as Err3, Warning as Warn2};
    let (_s, db, c) = fixture().await;
    let db = std::sync::Arc::new(db);
    escalation_targets(&c).await;
    init(&c, 100).await;
    tick(&c, 1000).await;
    let grace = take(&c, active(&c).await.unwrap().unwrap().id, 1000).await;
    publish(&c, &grace, Ok(vec![None, None]), 1001)
        .await
        .unwrap();
    assert_eq!(lifecycle(&c).await.unwrap().grace_phase, "expired");
    batch(&c, 1010, Some(Warn2), Some(Warn2), "warning").await;
    assert_eq!(drain_deliveries(&db, &c).await.len(), 2);
    let transitions = count(&c, "SELECT count(*) FROM health_transitions").await;
    let events = count(&c, "SELECT count(*) FROM notification_events").await;

    // An exhausted transition sequence rolls the whole escalation publication back: no
    // transition, no captured event and the stored warning are all unchanged.
    let high_water = count(
        &c,
        "SELECT seq FROM sqlite_sequence WHERE name='health_transitions'",
    )
    .await;
    c.execute(
        "UPDATE sqlite_sequence SET seq=? WHERE name='health_transitions'",
        [MAX_INTEGER],
    )
    .await
    .unwrap();
    let id = admit(&c, HealthScope::All, 1020).await;
    let first = take(&c, id, 1020).await;
    let outcome = publish(
        &c,
        &first,
        Ok(observed(&first, Some(Err3), Some(Err3), "error")),
        1021,
    )
    .await;
    assert!(matches!(
        outcome,
        Err(Error(_, "health_generation_exhausted"))
    ));
    assert_eq!(
        count(&c, "SELECT count(*) FROM health_transitions").await,
        transitions
    );
    assert_eq!(
        count(&c, "SELECT count(*) FROM notification_events").await,
        events
    );
    assert_eq!(
        count(&c, "SELECT count(*) FROM health_checks WHERE severity=2").await,
        2
    );
    assert!(drain_deliveries(&db, &c).await.is_empty());

    // Retry after recovery publishes the escalation once, under the retry's attempt.
    c.execute(
        "UPDATE sqlite_sequence SET seq=? WHERE name='health_transitions'",
        [high_water],
    )
    .await
    .unwrap();
    recover(&c, 1022, "storage_error").await.unwrap();
    let second = take(&c, id, 1030).await;
    assert_eq!(second.attempts, 2);
    publish(
        &c,
        &second,
        Ok(observed(&second, Some(Err3), Some(Err3), "error")),
        1031,
    )
    .await
    .unwrap();
    // A replayed callback for either attempt cannot add another escalation.
    for cmd in [&first, &second] {
        publish(
            &c,
            cmd,
            Ok(observed(cmd, Some(Err3), Some(Err3), "error")),
            1032,
        )
        .await
        .unwrap();
    }
    assert_eq!(
        count(&c, &format!("SELECT count(*) FROM health_transitions WHERE command_id='{id}' AND command_attempt=2 AND kind='issue' AND severity=3")).await,
        2
    );
    assert_eq!(
        count(&c, "SELECT count(*) FROM health_transitions").await,
        transitions + 2
    );
    assert_eq!(
        drain_deliveries(&db, &c).await,
        expect(&[
            ("all", "movies", "health_issue", 3),
            ("all", "tv", "health_issue", 3),
            ("errors", "movies", "health_issue", 3),
            ("errors", "tv", "health_issue", 3),
        ])
    );

    // Partial attempt: TV de-escalates to a warning and re-escalates while movies fails to
    // evaluate. The TV escalation published by attempt one is not repeated by the retry.
    batch(&c, 1040, Some(Warn2), Some(Err3), "warning again").await;
    assert!(drain_deliveries(&db, &c).await.is_empty(), "downgrade");
    let id = admit(&c, HealthScope::All, 1050).await;
    let first = take(&c, id, 1050).await;
    let results = first
        .members
        .iter()
        .map(|m| {
            if m.identity.scope == HealthScope::Tv {
                Ok(warning(m, "error").map(|mut v| {
                    v.severity = Err3;
                    v
                }))
            } else {
                Err("check_failed")
            }
        })
        .collect();
    publish_outcomes(&c, &first, results, 1051).await.unwrap();
    assert!(matches!(
        read(&c, id).await.unwrap().status,
        CommandStatus::RetryWait
    ));
    assert_eq!(
        drain_deliveries(&db, &c).await,
        expect(&[
            ("all", "tv", "health_issue", 3),
            ("errors", "tv", "health_issue", 3)
        ])
    );
    let second = take(&c, id, 1060).await;
    publish(
        &c,
        &second,
        Ok(observed(&second, Some(Err3), Some(Err3), "error")),
        1061,
    )
    .await
    .unwrap();
    assert!(matches!(
        read(&c, id).await.unwrap().status,
        CommandStatus::Succeeded
    ));
    assert!(
        drain_deliveries(&db, &c).await.is_empty(),
        "retry repeats neither the TV escalation nor the unchanged movies error"
    );
}

#[tokio::test]
async fn discovery_scopes_group_missing_roots_and_recover_without_disclosing_settings() {
    use crate::{
        notifications::model::NotificationInput,
        providers::{CredentialKey, router_with_refresh},
    };
    use std::sync::Arc;
    async fn generation(c: &Connection, scope: &str, key: &str) -> i64 {
        count(
            c,
            &format!(
                "SELECT generation FROM health_checks WHERE scope='{scope}' AND check_key='{key}'"
            ),
        )
        .await
    }

    let (scratch, db, c) = fixture_all().await;
    let db = Arc::new(db);
    let key = CredentialKey::from_hex(&"a1".repeat(32)).unwrap();
    let (_, client) = router_with_refresh(db.clone(), Some(Arc::new(key)));
    let lists = crate::import_lists::store::Store {
        db: db.clone(),
        key: None,
    };
    backoff_provider(&c).await;
    for (scope, endpoint) in [
        (HealthScope::Tv, "http://example.invalid/Torznab/All/API"),
        (
            HealthScope::Movies,
            "http://example.invalid/api/v2.0/indexers/ALL/results/torznab",
        ),
    ] {
        let jackett = HealthIdentity {
            scope,
            check_key: "jackett_all".into(),
        };
        c.execute(
            "UPDATE providers SET endpoint=?,revision=revision+1",
            [endpoint],
        )
        .await
        .unwrap();
        let warning = discovery::evaluate(&db, &client, &jackett)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(warning.severity, HealthSeverity::Warning);
        assert!(!warning.message.contains("example.invalid"));
        assert!(warning.message.contains("Backoff fixture"));
        c.execute(
            "UPDATE providers SET endpoint='http://example.invalid/all',revision=revision+1",
            (),
        )
        .await
        .unwrap();
        assert!(
            discovery::evaluate(&db, &client, &jackett)
                .await
                .unwrap()
                .is_none()
        );
        let media = scope.text();
        let root = scratch.0.join(media);
        c.execute(
            "INSERT INTO root_folders(media_type,path) VALUES(?,?)",
            params![media, root.to_str().unwrap()],
        )
        .await
        .unwrap();
        // A change to one list must fence an earlier observation only in its domain.
        let peer = if media == "tv" { "movies" } else { "tv" };
        let other = generation(&c, peer, "import_list_root").await;
        let before = generation(&c, media, "import_list_root").await;
        let status = generation(&c, media, "import_list_status").await;
        let peer_status = generation(&c, peer, "import_list_status").await;
        let mut draft: crate::import_lists::model::ImportListInput =
            serde_json::from_value(serde_json::json!({
                "name":"scoped","implementation":"custom","enabled":false,"media_type":media,
                "settings":{"url":"https://example.invalid/list"}
            }))
            .unwrap();
        let created = lists.create(&draft).await.unwrap();
        assert_eq!(generation(&c, media, "import_list_root").await, before + 1);
        draft.revision = Some(created.revision);
        draft.root_folder_id = Some(c.last_insert_rowid());
        lists.update(&created.id.to_string(), &draft).await.unwrap();
        assert_eq!(generation(&c, media, "import_list_root").await, before + 2);
        lists.delete(&created.id.to_string()).await.unwrap();
        assert_eq!(generation(&c, media, "import_list_root").await, before + 3);
        assert_eq!(generation(&c, peer, "import_list_root").await, other);
        // A healthy list has no outage row to delete on create, edit or removal.
        assert_eq!(
            generation(&c, media, "import_list_status").await,
            status + 3
        );
        assert_eq!(
            generation(&c, peer, "import_list_status").await,
            peer_status
        );
        let check = HealthIdentity {
            scope,
            check_key: "import_list_root".into(),
        };
        for n in 0..2 {
            c.execute("INSERT INTO import_lists(id,media_type,name,implementation,enabled,root_folder_id,series_type,season_folder,minimum_availability,settings_json,created_at,updated_at) VALUES(?,?,?,'fixture',0,(SELECT id FROM root_folders WHERE media_type=?),?,?,?,'{}',1,1)",params![Uuid::new_v4().to_string(),media,format!("list-{n}"),media,(media=="tv").then_some("standard"),(media=="tv").then_some(1),(media=="movies").then_some("released")]).await.unwrap();
        }
        let issue = discovery::evaluate(&db, &client, &check)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(issue.severity, HealthSeverity::Error);
        assert!(issue.message.starts_with("1 import list root location is"));
        assert!(issue.message.contains(root.to_str().unwrap()));
        assert!(issue.message.contains("list-0, list-1"));
        std::fs::create_dir(root).unwrap();
        assert!(
            discovery::evaluate(&db, &client, &check)
                .await
                .unwrap()
                .is_none()
        );
    }
    let store = client.notification_store();
    let mut input:NotificationInput=serde_json::from_value(serde_json::json!({"name":"fixture","implementation":"slack","movies":{"triggers":{"on_grab":true}},"secrets":{"webhook_url":"https://discord.invalid/private-path"}})).unwrap();
    let before = generation(&c, "movies", "slack_url").await;
    let tv_status = generation(&c, "tv", "notification_status").await;
    let movie_status = generation(&c, "movies", "notification_status").await;
    let target = store.create(&input).await.unwrap();
    assert_eq!(generation(&c, "movies", "slack_url").await, before + 1);
    let check = HealthIdentity {
        scope: HealthScope::Movies,
        check_key: "slack_url".into(),
    };
    let warning = discovery::evaluate(&db, &client, &check)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(warning.reason, "slack_discord_url");
    assert!(!warning.message.contains("private-path"));
    assert!(warning.message.contains("fixture"));
    input.revision = Some(target.revision);
    input.secrets.insert(
        "webhook_url".to_owned(),
        Some("https://example.invalid/Discord".into()),
    );
    let corrected = store.update(&target.id.to_string(), &input).await.unwrap();
    assert_eq!(generation(&c, "movies", "slack_url").await, before + 2);
    assert!(
        discovery::evaluate(&db, &client, &check)
            .await
            .unwrap()
            .is_none()
    );
    // Removing movie scope needs the pre-edit scopes. A TV-only deletion must not
    // supersede a movie observation, while deleting a movie destination must.
    input.revision = Some(corrected.revision);
    input.tv =
        Some(serde_json::from_value(serde_json::json!({"triggers":{"on_grab":true}})).unwrap());
    let movies = input.movies.take();
    store.update(&target.id.to_string(), &input).await.unwrap();
    assert_eq!(generation(&c, "movies", "slack_url").await, before + 3);
    store.delete(&target.id.to_string()).await.unwrap();
    assert_eq!(generation(&c, "movies", "slack_url").await, before + 3);
    input.revision = None;
    input.movies = movies;
    let target = store.create(&input).await.unwrap();
    store.delete(&target.id.to_string()).await.unwrap();
    assert_eq!(generation(&c, "movies", "slack_url").await, before + 5);
    // The edit from movies to TV invalidates both domains, then only TV on deletion.
    assert_eq!(
        generation(&c, "movies", "notification_status").await,
        movie_status + 5
    );
    assert_eq!(
        generation(&c, "tv", "notification_status").await,
        tv_status + 4
    );
    assert_eq!(count(&c, "SELECT count(*) FROM health_checks WHERE check_key IN ('import_list_root','slack_url') AND (pending_reasons & 8)!=0 AND due_at IS NOT NULL").await,3);
}

#[tokio::test]
async fn outage_status_distinguishes_retry_partial_total_and_expiry_per_domain() {
    use crate::import_lists::{providers::FetchError, sync::fail_or_retry};
    async fn observe(c: &Connection, at: i64) -> (HealthCommand, Vec<Option<HealthIssue>>) {
        let id = admit(c, HealthScope::All, at).await;
        let cmd = take(c, id, at).await;
        let mut observations = Vec::new();
        for member in &cmd.members {
            observations.push(discovery::status(c, &member.identity, at).await.unwrap());
        }
        assert_eq!(observations.len(), 4);
        (cmd, observations)
    }
    let (_scratch, _db, c) = fixture_all().await;
    c.execute(
        "DELETE FROM health_checks WHERE check_key NOT IN ('notification_status','import_list_status')",
        (),
    )
    .await
    .unwrap();
    init(&c, 100).await;
    for scope in [HealthScope::Tv, HealthScope::Movies] {
        let media = scope.text();
        let check = HealthIdentity {
            scope,
            check_key: "import_list_status".into(),
        };
        let notify = HealthIdentity {
            scope,
            check_key: "notification_status".into(),
        };
        for n in 0..2 {
            let id = Uuid::new_v4().to_string();
            let run = Uuid::new_v4().to_string();
            c.execute("INSERT INTO import_lists(id,media_type,name,implementation,series_type,season_folder,minimum_availability,settings_json,created_at,updated_at) VALUES(?,?,?,'fixture',?,?,?,'{}',1,1)",params![id.as_str(),media,format!("list-{n}"),(media=="tv").then_some("standard"),(media=="tv").then_some(1),(media=="movies").then_some("released")]).await.unwrap();
            c.execute("INSERT INTO import_list_runs(id,list_id,media_type,origin,status,next_attempt_at,created_at) VALUES(?,?,?,'scheduled','running',1,1)",params![run.as_str(),id.as_str(),media]).await.unwrap();
            c.execute("INSERT INTO notifications(id,name,implementation,settings_json,created_at,updated_at) VALUES(?,?,'ntfy','{}',1,1)",params![id.as_str(),format!("{media}-{n}")]).await.unwrap();
            c.execute(
                "INSERT INTO notification_scopes(notification_id,media_type,on_add) VALUES(?,?,1)",
                params![id.as_str(), media],
            )
            .await
            .unwrap();
            if n == 1 {
                for key in [&check, &notify] {
                    let issue = discovery::status(&c, key, 100).await.unwrap().unwrap();
                    assert_eq!(issue.severity, HealthSeverity::Warning);
                    let prefix = if key == &check { "list" } else { media };
                    assert!(issue.message.contains(&format!("{prefix}-0")));
                    assert!(!issue.message.contains(&format!("{prefix}-1")));
                }
            }
            fail_or_retry(&c, &run, &id, 1, FetchError::Timeout)
                .await
                .unwrap();
            if n == 0 {
                assert!(discovery::status(&c, &check, 100).await.unwrap().is_none());
            }
            // Count actual transport failures, including the retry before exhaustion.
            for _ in 0..2 {
                c.execute(
                    "UPDATE import_list_runs SET status='running' WHERE id=?",
                    [run.as_str()],
                )
                .await
                .unwrap();
                fail_or_retry(&c, &run, &id, 1, FetchError::Timeout)
                    .await
                    .unwrap();
            }
            c.execute(
                "INSERT INTO notification_outages VALUES(?,?,200)",
                params![id.as_str(), media],
            )
            .await
            .unwrap();
            for key in [&check, &notify] {
                assert_eq!(
                    discovery::status(&c, key, 100)
                        .await
                        .unwrap()
                        .unwrap()
                        .severity,
                    HealthSeverity::Error
                );
            }
            if n == 1 {
                // A revised destination or list must not inherit an existing block.
                c.execute(
                    "UPDATE notifications SET revision=revision+1 WHERE id=?",
                    [id.as_str()],
                )
                .await
                .unwrap();
                c.execute(
                    "UPDATE import_lists SET revision=revision+1 WHERE id=?",
                    [id.as_str()],
                )
                .await
                .unwrap();
                for key in [&check, &notify] {
                    let issue = discovery::status(&c, key, 100).await.unwrap().unwrap();
                    assert_eq!(issue.severity, HealthSeverity::Warning);
                    assert!(issue.message.starts_with("1 of 2"));
                }
                // An upgrade option without its import trigger is inactive. Only
                // movies count a list that syncs membership without adding items.
                c.execute(
                    "UPDATE notification_scopes SET on_add=0,on_upgrade=1 WHERE notification_id=?",
                    [id.as_str()],
                )
                .await
                .unwrap();
                c.execute(
                    "UPDATE import_lists SET enable_automatic_add=0,revision=revision+1 WHERE id=?",
                    [id.as_str()],
                )
                .await
                .unwrap();
                let notification = discovery::status(&c, &notify, 100).await.unwrap().unwrap();
                assert_eq!(notification.severity, HealthSeverity::Error);
                let list = discovery::status(&c, &check, 100).await.unwrap().unwrap();
                assert_eq!(
                    list.severity,
                    if scope == HealthScope::Tv {
                        HealthSeverity::Error
                    } else {
                        HealthSeverity::Warning
                    }
                );
                c.execute(
                    "UPDATE import_lists SET enabled=0,revision=revision+1 WHERE id=?",
                    [id.as_str()],
                )
                .await
                .unwrap();
                let list = discovery::status(&c, &check, 100).await.unwrap().unwrap();
                assert_eq!(list.severity, HealthSeverity::Error);
            }
        }
        assert!(discovery::status(&c, &notify, 200).await.unwrap().is_none());
        // Compare at the recorded deadline, independent of fixture execution speed.
        let until = count(
            &c,
            &format!("SELECT disabled_until FROM import_list_outages WHERE media_type='{media}'"),
        )
        .await;
        assert!(
            discovery::status(&c, &check, until - 1)
                .await
                .unwrap()
                .is_some()
        );
        assert!(
            discovery::status(&c, &check, until)
                .await
                .unwrap()
                .is_none()
        );
    }
    // Changing a deadline while a probe runs must invalidate each affected
    // observation. An unchanged repeat must not emit another issue event.
    let (cmd, results) = observe(&c, 100).await;
    publish(&c, &cmd, Ok(results), 100).await.unwrap();
    let (cmd, results) = observe(&c, 101).await;
    let generation = count(&c, "SELECT sum(generation) FROM health_checks").await;
    c.execute_batch(
        "UPDATE notification_outages SET disabled_until=204;
         UPDATE import_list_outages SET disabled_until=205;",
    )
    .await
    .unwrap();
    assert_eq!(
        count(&c, "SELECT sum(generation) FROM health_checks").await,
        generation + 4
    );
    publish(&c, &cmd, Ok(results), 102).await.unwrap();
    assert_eq!(
        read(&c, cmd.id).await.unwrap().error_code.as_deref(),
        Some("stale_inputs")
    );
    let (cmd, results) = observe(&c, 103).await;
    publish(&c, &cmd, Ok(results), 103).await.unwrap();
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM health_transitions WHERE kind='issue'"
        )
        .await,
        4
    );
    // Notification expiry crosses publication, list expiry crosses a sweep.
    // Neither stale result can replace the four current issues before recovery.
    let (cmd, results) = observe(&c, 203).await;
    publish(&c, &cmd, Ok(results), 204).await.unwrap();
    assert_eq!(
        read(&c, cmd.id).await.unwrap().error_code.as_deref(),
        Some("stale_inputs")
    );
    assert_eq!(
        count(&c, "SELECT count(*) FROM health_checks WHERE severity=3").await,
        4
    );
    tick(&c, 205).await;
    let (cmd, results) = observe(&c, 206).await;
    publish(&c, &cmd, Ok(results), 206).await.unwrap();
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM health_transitions WHERE kind='restored'"
        )
        .await,
        4
    );
    assert_eq!(
        count(&c, "SELECT count(*) FROM notification_outages").await,
        0
    );
    assert_eq!(
        count(&c, "SELECT count(*) FROM import_list_outages").await,
        0
    );
}

#[tokio::test]
async fn movie_settings_health_tracks_disabled_accounts_and_legacy_folder_tokens() {
    let (_scratch, db, c) = fixture_all().await;
    let db = std::sync::Arc::new(db);
    let (_, client) = crate::providers::router_with_refresh(db.clone(), None);
    let movie = |key: &str| HealthIdentity {
        scope: HealthScope::Movies,
        check_key: key.into(),
    };
    let account = movie("ptp_old_settings");
    let folder = movie("movie_folder_naming");
    for id in [&account, &folder] {
        assert!(
            discovery::evaluate(&db, &client, id)
                .await
                .unwrap()
                .is_none()
        );
        let tv = HealthIdentity {
            scope: HealthScope::Tv,
            check_key: id.check_key.clone(),
        };
        assert!(discovery::evaluate(&db, &client, &tv).await.is_err());
    }
    let id = Uuid::new_v4().to_string();
    c.execute("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint) VALUES(?,'passthepopcorn','private-fixture',0,1,1,1,'https://example.invalid')",[id.as_str()]).await.unwrap();
    let issue = discovery::evaluate(&db, &client, &account)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(issue.severity, HealthSeverity::Warning);
    assert!(issue.message.contains("private-fixture"));
    assert!(!issue.message.contains("example.invalid"));
    c.execute(
        "UPDATE providers SET credentials=zeroblob(48),revision=revision+1 WHERE id=?",
        [id.as_str()],
    )
    .await
    .unwrap();
    assert!(matches!(
        discovery::evaluate(&db, &client, &account).await,
        Err("check_failed")
    ));
    c.execute("DELETE FROM providers WHERE id=?", [id.as_str()])
        .await
        .unwrap();
    assert!(
        discovery::evaluate(&db, &client, &account)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(count(&c,"SELECT generation FROM health_checks WHERE check_key='ptp_old_settings' AND pending_reasons=8").await,3);

    for token in [
        "Original Title",
        "Original.Filename",
        "Release Group",
        "Edition Tags",
        "Quality Title",
        "Quality Full",
        "MediaInfo VideoCodec",
        "mediainfo-audiolanguages:EN",
    ] {
        c.execute("UPDATE naming_settings SET movie_folder_format=?, revision=revision+1 WHERE domain='movies'",[format!("private-fixture {{{token}}}")]).await.unwrap();
        let issue = discovery::evaluate(&db, &client, &folder)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(issue.severity, HealthSeverity::Error);
        assert!(!issue.message.contains("private-fixture"));
    }
    c.execute("UPDATE naming_settings SET movie_folder_format='{Movie Title} ({Release Year}) Quality Full',standard_movie_format='{Quality Full}',revision=revision+1 WHERE domain='movies'",()).await.unwrap();
    assert!(
        discovery::evaluate(&db, &client, &folder)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(count(&c,"SELECT generation FROM health_checks WHERE check_key='movie_folder_naming' AND pending_reasons=8").await,9);
}

#[tokio::test]
async fn deployment_health_uses_effective_host_identity_and_scoped_sanitized_warnings() {
    use crate::host::{
        HostConfig,
        auth::{AuthMethod, AuthRequired},
    };
    use std::sync::Arc;
    let (_scratch, db, _c) = fixture_all().await;
    let db = Arc::new(db);
    let bound = "127.0.0.1:8912".parse().unwrap();
    assert!(HostConfig::from_values(None, Some("*")).is_err());
    for (hosts, installed, method, required, warning) in [
        (
            None,
            false,
            AuthMethod::Default,
            AuthRequired::Enabled,
            true,
        ),
        (
            Some("localhost"),
            false,
            AuthMethod::Default,
            AuthRequired::Enabled,
            false,
        ),
        (
            None,
            true,
            AuthMethod::Default,
            AuthRequired::Enabled,
            false,
        ),
        (
            None,
            true,
            AuthMethod::External,
            AuthRequired::Enabled,
            true,
        ),
        (
            Some("media.example"),
            true,
            AuthMethod::External,
            AuthRequired::Enabled,
            false,
        ),
        (
            None,
            true,
            AuthMethod::Forms,
            AuthRequired::DisabledForLocalAddresses,
            true,
        ),
        (
            Some("media.example"),
            true,
            AuthMethod::Forms,
            AuthRequired::DisabledForLocalAddresses,
            false,
        ),
    ] {
        let mut config = HostConfig::from_values(None, hosts)
            .unwrap()
            .with_auth_method(method)
            .with_auth_required(required);
        if installed {
            config = config.for_installed_ui();
        }
        let _app = config
            .apply_with_identity(axum::Router::new(), bound, db.clone())
            .await
            .unwrap();
        let check = HealthIdentity {
            scope: HealthScope::System,
            check_key: "allowed_hosts".into(),
        };
        let issue = discovery::installation(&db, &check).await.unwrap();
        assert_eq!(issue.is_some(), warning);
        if let Some(issue) = issue {
            assert_eq!(issue.severity, HealthSeverity::Warning);
            assert_eq!(issue.identity, check);
            assert!(!issue.message.contains("127.0.0.1"));
        }
    }
}

#[tokio::test]
async fn edited_list_does_not_inherit_outage_failures() {
    use crate::import_lists::{providers::FetchError, sync::fail_or_retry};
    let (_scratch, _db, c) = fixture_all().await;
    let id = Uuid::new_v4().to_string();
    let run = Uuid::new_v4().to_string();
    c.execute("INSERT INTO import_lists(id,media_type,name,implementation,minimum_availability,settings_json,created_at,updated_at) VALUES(?,'movies','changed','fixture','released','{}',1,1)",[id.as_str()]).await.unwrap();
    c.execute("INSERT INTO import_list_runs(id,list_id,media_type,origin,status,next_attempt_at,created_at) VALUES(?,?,'movies','scheduled','running',1,1)",params![run.as_str(),id.as_str()]).await.unwrap();
    for _ in 0..2 {
        fail_or_retry(&c, &run, &id, 1, FetchError::Timeout)
            .await
            .unwrap();
        c.execute(
            "UPDATE import_list_runs SET status='running' WHERE id=?",
            [run.as_str()],
        )
        .await
        .unwrap();
    }
    c.execute(
        "UPDATE import_lists SET revision=revision+1 WHERE id=?",
        [id.as_str()],
    )
    .await
    .unwrap();
    fail_or_retry(&c, &run, &id, 2, FetchError::Timeout)
        .await
        .unwrap();
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM import_list_runs WHERE status='failed' AND attempts=3"
        )
        .await,
        1
    );
    assert_eq!(
        count(&c, "SELECT count(*) FROM import_list_outages").await,
        0
    );
}

#[tokio::test]
async fn deployment_invalidation_expiry_scheduling_and_recovery() {
    let (_scratch, db, c) = fixture_all().await;
    c.execute("DELETE FROM health_checks WHERE check_key NOT IN ('update','api_key','password_reset_token','sqlite_version')",()).await.unwrap();
    c.execute_batch(
        "INSERT INTO administrator VALUES(1,NULL,'operator','$argon2id$test');
                     INSERT INTO administrator_reset VALUES(1,lower(hex(zeroblob(32))),200);",
    )
    .await
    .unwrap();
    let reset = HealthIdentity {
        scope: HealthScope::System,
        check_key: "password_reset_token".into(),
    };
    assert_eq!(
        deployment::reset(&c, &reset, 199)
            .await
            .unwrap()
            .unwrap()
            .severity,
        HealthSeverity::Notice
    );
    let other = HealthIdentity {
        scope: HealthScope::Movies,
        ..reset.clone()
    };
    assert!(deployment::reset(&c, &other, 199).await.is_err());
    init(&c, 100).await;
    let cmd = take(&c, admit(&c, HealthScope::All, 100).await, 100).await;
    assert_eq!(cmd.members.len(), 4);
    deployment::release_checked(&db, true).await.unwrap();
    let generations = count(
        &c,
        "SELECT sum(generation) FROM health_checks WHERE check_key='update'",
    )
    .await;
    deployment::release_checked(&db, true).await.unwrap();
    assert_eq!(
        count(
            &c,
            "SELECT sum(generation) FROM health_checks WHERE check_key='update'"
        )
        .await,
        generations
    );
    publish(&c, &cmd, Ok(vec![None; 4]), 101).await.unwrap();
    assert_eq!(
        read(&c, cmd.id).await.unwrap().error_code.as_deref(),
        Some("stale_inputs")
    );
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM health_checks WHERE severity IS NOT NULL"
        )
        .await,
        0
    );
    deployment::release_checked(&db, false).await.unwrap();
    let cmd = take(&c, admit(&c, HealthScope::All, 150).await, 150).await;
    publish(&c, &cmd, Ok(vec![None; 4]), 151).await.unwrap();
    assert_eq!(count(&c,"SELECT count(*) FROM health_checks WHERE severity=1 AND scope='system' AND check_key='password_reset_token'").await,1);
    tick(&c, 199).await;
    assert!(active(&c).await.unwrap().is_none());
    tick(&c, 200).await;
    let command = active(&c).await.unwrap().unwrap();
    assert_eq!(command.members.len(), 1);
    assert_eq!(command.members[0].identity, reset);
    let cmd = take(&c, command.id, 200).await;
    publish(&c, &cmd, Ok(vec![None]), 200).await.unwrap();
    assert_eq!(count(&c,"SELECT count(*) FROM health_transitions WHERE kind='restored' AND check_key='password_reset_token'").await,1);
    c.execute("UPDATE application_credentials SET revision=1,key_digest=lower(hex(zeroblob(32))) WHERE application='sonarr'",()).await.unwrap();
    assert_eq!(count(&c,"SELECT count(*) FROM health_checks WHERE scope='system' AND check_key='api_key' AND pending_reasons=8").await,1);
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM health_checks WHERE scope='movies' AND pending_reasons<>0"
        )
        .await,
        0
    );
    c.execute(
        "UPDATE health_lifecycle SET grace_phase='expired',last_batch_completed_at=1000",
        (),
    )
    .await
    .unwrap();
    // The full manual pass finished at 151. Neither the scoped reset nor the config event moves its deadline.
    tick(&c, 21700).await;
    assert_eq!(
        lifecycle(&c).await.unwrap().next_scheduled_at,
        151 + INTERVAL_SECONDS
    );
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM health_checks WHERE pending_reasons&2<>0"
        )
        .await,
        0
    );
    tick(&c, 151 + INTERVAL_SECONDS).await;
    assert_eq!(
        count(
            &c,
            "SELECT count(*) FROM health_checks WHERE pending_reasons&2<>0"
        )
        .await,
        3 // Each installation check once; the SQLite version is not scheduled.
    );
    assert_eq!(
        count(
            &c,
            "SELECT pending_reasons FROM health_checks WHERE check_key='sqlite_version'"
        )
        .await,
        0
    );
}

#[tokio::test]
async fn owner_moves_deletions_and_import_results_recheck_only_applicable_paths() {
    let (_scratch, _db, c) = fixture_all().await;
    c.execute_batch(
        "INSERT INTO series(id,title,path) VALUES(1,'Pilot','/tv/Pilot');
        INSERT INTO movie_metadata(id,title) VALUES(1,'Film');
        INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'/movies/Film');",
    )
    .await
    .unwrap();
    for (table, scope, media) in [
        ("series", "tv", MediaDomain::Tv),
        ("movies", "movies", MediaDomain::Movies),
    ] {
        let before = count(
            &c,
            &format!("SELECT sum(generation) FROM health_checks WHERE scope<>'{scope}'"),
        )
        .await;
        let tx = c
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .await
            .unwrap();
        tx.execute(
            &format!("UPDATE {table} SET path='/changed/1' WHERE id=1"),
            (),
        )
        .await
        .unwrap();
        tx.execute(&format!("DELETE FROM {table} WHERE id=1"), ())
            .await
            .unwrap();
        assert_eq!(count(&tx,&format!("SELECT count(*) FROM health_checks WHERE scope='{scope}' AND check_key IN ('root_folder','import_list_root','mount_read_only') AND generation=3 AND pending_reasons=8")).await,3);
        tx.execute("UPDATE health_checks SET pending_reasons=0,due_at=NULL,observed_generation=generation,observed_epoch=(SELECT epoch FROM health_lifecycle),checked_at=1,severity=0 WHERE scope=?",[scope]).await.unwrap();
        tx.execute("UPDATE health_checks SET severity=3,reason='probe',message='probe',wiki_url='https://example.invalid' WHERE scope=? AND check_key='recycle_bin'",[scope]).await.unwrap();
        path_diagnostics_changed(&tx, media, PathDiagnosticChange::Failure)
            .await
            .unwrap();
        assert_eq!(count(&tx,&format!("SELECT count(*) FROM health_checks WHERE scope='{scope}' AND pending_reasons=8 AND check_key IN ('root_folder','import_list_root')")).await,2);
        assert_eq!(count(&tx,&format!("SELECT pending_reasons FROM health_checks WHERE scope='{scope}' AND check_key='recycle_bin'")).await,0);
        path_diagnostics_changed(&tx, media, PathDiagnosticChange::Completion)
            .await
            .unwrap();
        assert_eq!(count(&tx,&format!("SELECT pending_reasons FROM health_checks WHERE scope='{scope}' AND check_key='recycle_bin'")).await,8);
        assert_eq!(
            count(
                &tx,
                &format!("SELECT sum(generation) FROM health_checks WHERE scope<>'{scope}'")
            )
            .await,
            before
        );
        tx.rollback().await.unwrap();
    }
}

#[tokio::test]
async fn season_folder_warning_follows_series_and_naming_settings() {
    let (_scratch, db, c) = fixture_all().await;
    let db = std::sync::Arc::new(db);
    let (_, client) = crate::providers::router_with_refresh(db.clone(), None);
    let id = HealthIdentity {
        scope: HealthScope::Tv,
        check_key: "season_folder_naming".into(),
    };
    let check = || discovery::evaluate(&db, &client, &id);
    assert!(check().await.unwrap().is_none());
    c.execute_batch(
        "INSERT INTO series(id,title,path) VALUES(1,'Pilot','/tv/Pilot');
        INSERT INTO library_settings(media_type,series_id,season_folder) VALUES('tv',1,1);",
    )
    .await
    .unwrap();
    // Reasoning: 0257 seeds TV season_folder_format='Season {season}' on fresh DBs (#648),
    // so enabling season_folder with the shipped defaults produces no warning until the format
    // is explicitly cleared.
    assert!(check().await.unwrap().is_none());
    c.execute(
        "UPDATE naming_settings SET season_folder_format=NULL, revision=revision+1 WHERE domain='tv'",
        (),
    )
    .await
    .unwrap();
    let issue = check().await.unwrap().unwrap();
    assert_eq!(issue.severity, HealthSeverity::Warning);
    assert!(issue.message.contains("Automatic imports"));
    for (sql, warns) in [
        (
            "UPDATE naming_settings SET season_folder_format='Season {season:00}', revision=revision+1 WHERE domain='tv'",
            false,
        ),
        (
            "UPDATE naming_settings SET season_folder_format=NULL, revision=revision+1 WHERE domain='tv'",
            true,
        ),
        (
            "UPDATE library_settings SET season_folder=0 WHERE series_id=1",
            false,
        ),
        (
            "UPDATE library_settings SET season_folder=1 WHERE series_id=1",
            true,
        ),
        ("DELETE FROM library_settings WHERE series_id=1", false),
    ] {
        c.execute(sql, ()).await.unwrap();
        assert_eq!(check().await.unwrap().is_some(), warns);
    }
    // Reasoning: was 6 before 0257; clearing the seeded default season_folder_format adds one
    // extra health_season_folder_format trigger increment (1 insert + 1 initial clear + 5 loop steps).
    assert_eq!(count(&c,"SELECT generation FROM health_checks WHERE check_key='season_folder_naming' AND pending_reasons=8").await,7);
}
