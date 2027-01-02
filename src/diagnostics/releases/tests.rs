use super::*;
use tokio::time::advance;

fn invalid_source() -> Source {
    Source {
        feed: None,
        directory: PathBuf::from("/"),
        database: env::current_exe().unwrap(),
        channel: "stable".into(),
        key: [0; 32],
    }
}

#[tokio::test(start_paused = true)]
async fn scheduled_checks_repeat_after_six_hours_and_share_the_manual_slot() {
    // A deliberately unusable directory makes every attempt terminate
    // without reading a package, including the periodic retry.
    let root = env::temp_dir().join(format!("release-clock-{}", Uuid::new_v4()));
    std::fs::create_dir(&root).unwrap();
    let path = root.join("db");
    let db = Arc::new(crate::db::Database::open_local(&path).await.unwrap());
    let checker = Checker::start(Ok(invalid_source()), &db).await.unwrap();
    let mut updates = checker.report.subscribe();
    updates.wait_for(|s| s.history.len() == 1).await.unwrap();
    advance(INTERVAL - Duration::from_secs(1)).await;
    assert_eq!(updates.borrow().history.len(), 1);
    advance(Duration::from_secs(1)).await;
    updates.wait_for(|s| s.history.len() == 2).await.unwrap();
    checker.request(true).await.unwrap();
    checker.request(true).await.unwrap();
    updates.wait_for(|s| !s.checking).await.unwrap();
    let state = updates.borrow();
    assert_eq!(state.history.len(), 3);
    assert!(state.history[0].manual);
    assert!(!state.history[1].manual);
    assert!(state.history.iter().all(|v| matches!(
        v.result,
        ReleaseCheckResult::Failed {
            reason: BAD_DIRECTORY
        }
    )));
    drop(state);
    drop(updates);
    drop(checker);
    // Restart revalidates files for installation, but keeps a future deadline and
    // records the interrupted attempt independently of the new verification.
    let due = chrono::Utc::now().timestamp() + 3600;
    let interrupted = Uuid::new_v4().to_string();
    {
        let c = db.connect().await.unwrap();
        c.execute("UPDATE release_check_runs SET next_run_at=?", [due])
            .await
            .unwrap();
        // The next interruption evicts the last settled deadline at the 32-row limit.
        c.execute(
            "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<31)
                 INSERT INTO release_check_runs(id,status,started_at,completed_at,priority)
                 SELECT printf('%036d',i),'failed',1,2,0 FROM n",
            (),
        )
        .await
        .unwrap();
        c.execute(
            "INSERT INTO release_check_runs(id,started_at,priority) VALUES(?,1,1)",
            [interrupted.clone()],
        )
        .await
        .unwrap();
    }
    drop(db);
    let db = Arc::new(crate::db::Database::open_local(&path).await.unwrap());
    let checker = Checker::start(Ok(invalid_source()), &db).await.unwrap();
    let mut updates = checker.report.subscribe();
    updates.wait_for(|s| s.history.len() == 1).await.unwrap();
    let c = db.connect().await.unwrap();
    let row=c.query("SELECT status,detail,next_run_at,(SELECT next_run_at FROM release_check_runs ORDER BY rowid DESC LIMIT 1),
            (SELECT count(*) FROM release_check_runs)
            FROM release_check_runs WHERE id=?",[interrupted]).await.unwrap().next().await.unwrap().unwrap();
    assert_eq!(row.get::<String>(0).unwrap(), "failed");
    assert_eq!(row.get::<String>(1).unwrap(), "Release check interrupted.");
    assert_eq!(row.get::<i64>(2).unwrap(), due);
    assert_eq!(row.get::<i64>(3).unwrap(), due);
    assert_eq!(row.get::<i64>(4).unwrap(), 32);
    drop(c);
    drop(checker);
    drop(db);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn reject_nested_release_source_and_noncanonical_input() {
    let mut source = invalid_source();
    source.directory = source.database.parent().unwrap().to_owned();
    assert_eq!(source.open_directory().unwrap_err(), BAD_DIRECTORY);
    source.directory.push("releases");
    assert_eq!(source.open_directory().unwrap_err(), BAD_DIRECTORY);
    assert!(numeric("1.+2.3").is_none());
    assert!(numeric("1.2.3.4").is_none());
    assert!(numeric("1.10.0") > numeric("1.9.1"));
    assert!(hex32(&"+f".repeat(32)).is_none());
}

#[test]
fn release_changes_validate_bounds_and_deserialize_in_manifest() {
    let valid = ReleaseChanges {
        new: vec!["Added rotated log file browser".into()],
        fixed: vec!["Fixed Quality Profile display order".into()],
    };
    assert!(valid.validate());

    let blank = ReleaseChanges {
        new: vec!["   ".into()],
        fixed: vec![],
    };
    assert!(!blank.validate());

    let control = ReleaseChanges {
        new: vec![],
        fixed: vec!["line\nbreak".into()],
    };
    assert!(!control.validate());

    let too_many = ReleaseChanges {
        new: (0..65).map(|i| format!("item {i}")).collect(),
        fixed: vec![],
    };
    assert!(!too_many.validate());

    let manifest: Manifest = serde_json::from_str(
        r#"{
                "product": "hrrdarr",
                "format": 1,
                "channel": "stable",
                "target": "x86_64-unknown-linux-gnu",
                "version": "0.2.0",
                "binary_sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                "web_sha256": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                "changes": {
                    "new": ["Charts"],
                    "fixed": ["Sliders"]
                }
            }"#,
    )
    .unwrap();
    assert_eq!(
        manifest.changes,
        Some(ReleaseChanges {
            new: vec!["Charts".into()],
            fixed: vec!["Sliders".into()],
        })
    );
}

#[test]
fn an_intervening_check_invalidates_the_probe_even_after_settlement() {
    let report = watch::Sender::new(ReleaseChecks {
        wake: None,
        channel: None,
        target: platform(),
        unsupported: None,
        checking: false,
        history: Vec::new(),
        install_unavailable: None,
        installations: Vec::new(),
    });
    let checker = Checker {
        source: Some(Arc::new(invalid_source())),
        report,
        db: std::sync::Weak::new(),
    };
    let old = checker.report.subscribe();
    checker.report.send_modify(|s| {
        s.history.push(ReleaseCheck {
            checked_at: 1,
            manual: true,
            result: ReleaseCheckResult::Available {
                version: "98.1.0".into(),
                changes: None,
            },
            manifest: Some(Arc::new(Manifest {
                version: "98.1.0".into(),
                channel: "stable".into(),
                target: platform(),
                product: "hrrdarr".into(),
                format: 1,
                binary_sha256: "a".repeat(64),
                web_sha256: "b".repeat(64),
                release_date: None,
                changes: None,
            })),
        })
    });
    let changed = checker.latest_view(old.borrow(), true).unwrap();
    assert_eq!(changed["version"], "98.1.0");
    assert_eq!(changed["installable"], false);
    let fresh = checker.report.subscribe();
    assert_eq!(
        checker.latest_view(fresh.borrow(), true).unwrap()["installable"],
        true
    );
}
