//! Synthetic Freebox OS app and two scoped tasks. No LAN client or real credential.
use axum::{
    Json, Router,
    body::Bytes,
    http::{HeaderMap, Method, Uri},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use hrrdarr::{
    api::MediaDomain,
    db::MediaTarget,
    providers::{
        Credentials, ProviderSettings,
        http::HttpClient,
        label_client::{
            control, details, prepare, reconcile, refresh_pages, submit, test_connection,
        },
        qbittorrent::{AddOutcome, AddSource, Control, DownloadStatus, QbitError, Reconciliation},
    },
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

const TV: &str = "0123456789abcdef0123456789abcdef01234567";
const MOVIE: &str = "1ef7768333d544e12c80ceca76c05b9fe7334f90";
const META: &[u8] =
    b"d4:infod6:lengthi1e4:name1:x12:piece lengthi16384e6:pieces20:12345678901234567890ee";
#[derive(Default)]
struct Fixture {
    tasks: Vec<Value>,
    adds: usize,
    patches: Vec<Value>,
    deletes: Vec<String>,
    logouts: usize,
    lose_reply: bool,
    interrupt: Option<Arc<tokio::sync::Notify>>,
}

#[tokio::test]
async fn freebox_app_auth_and_torrent_lifecycle_preserve_both_scopes() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/api/v1", listener.local_addr().unwrap());
    let settings = |tv: Value, movies: Value, directory: Value| {
        serde_json::from_value::<ProviderSettings>(json!({"implementation":"freebox","endpoint":endpoint,"directory":directory,"tv":tv,"movies":movies})).unwrap()
    };
    let config = settings(
        json!({"category":"tv","recent_priority":"first","add_paused":true}),
        json!({"category":"movies"}),
        Value::Null,
    );
    let credentials = Credentials::UsernamePassword {
        username: "fixture.app".into(),
        password: "fixture-only".into(),
    };
    let auth = Some(&credentials);
    let state = Arc::new(Mutex::new(Fixture::default()));
    let shared = state.clone();
    let router=Router::new().fallback(move |method:Method,uri:Uri,headers:HeaderMap,body:Bytes|{
        let shared=shared.clone();
        async move{
            let path=uri.path().strip_prefix("/api/v1/").unwrap();
            if matches!(path,"login"|"login/session"){
                assert!(!headers.contains_key("x-fbx-app-auth"));
            }else{assert_eq!(headers["x-fbx-app-auth"],"test-session");}
            assert!(!headers.contains_key("authorization"));
            if path == "downloads/" {
                let stop = {
                    let mut s = shared.lock().unwrap();
                    if s.tasks.is_empty() { None } else { s.interrupt.take() }
                };
                if let Some(signal) = stop {
                    signal.notify_one();
                    // Hold the ownership read so the submitter can be dropped before its PUT.
                    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                }
            }
            let mut s=shared.lock().unwrap();
            let result=match (method,path){
                (Method::GET,"login")=>json!({"challenge":"loopback"}),
                (Method::POST,"login/session")=>{
                    // Fixed test vector calculated independently of the production implementation.
                    assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(),json!({"app_id":"fixture.app","password":"00faac35fc4ea3bbe0696200847717014bd3d97d"}));
                    json!({"session_token":"test-session","permissions":{"downloader":true}})
                }
                (Method::POST,"login/logout/")=>{s.logouts+=1;json!(true)}
                (Method::GET,"downloads/config/")=>json!({"download_dir":STANDARD.encode("/disk/downloads/")}),
                (Method::GET,"downloads/")=>json!(s.tasks),
                (Method::POST,"downloads/add")=>{
                    let (id,hash,directory)=if headers["content-type"].to_str().unwrap().starts_with("multipart/"){
                        let data=std::str::from_utf8(&body).unwrap();
                        assert!(data.contains("name=\"download_file\"")&&data.contains(std::str::from_utf8(META).unwrap()));
                        assert!(data.contains(&STANDARD.encode("/disk/downloads/movies")));
                        (11,MOVIE,"/disk/downloads/movies")
                    }else{
                        let fields=url::form_urlencoded::parse(&body).into_owned().collect::<std::collections::BTreeMap<_,_>>();
                        assert_eq!(fields["download_url"],format!("magnet:?xt=urn:btih:{TV}"));
                        assert_eq!(fields["download_dir"],STANDARD.encode("/disk/downloads/tv"));
                        (10,TV,"/disk/downloads/tv")
                    };
                    s.tasks.push(json!({"id":id,"type":"bt","info_hash":hash,"download_dir":STANDARD.encode(directory),
                        "status":"downloading","name":"fixture-only test-session fixture.app","size":100,"rx_pct":5000}));
                    s.adds+=1;
                    if s.lose_reply { return Json(Value::Null); }
                    json!({"id":id})
                }
                (Method::PUT,"downloads/10")=>{
                    let patch=serde_json::from_slice::<Value>(&body).unwrap();
                    for key in ["status","queue_pos"] {
                        if let Some(value)=patch.get(key) { s.tasks[0][key]=value.clone(); }
                    }
                    s.patches.push(patch);
                    json!(true)
                }
                (Method::GET,"downloads/11/files")=>json!([{"filepath":STANDARD.encode("film.mkv"),"priority":"normal","size":100,"rx":100}]),
                (Method::DELETE,"downloads/11"|"downloads/10/erase")=>{
                    let id=if path.ends_with("erase"){10}else{11};
                    s.tasks.retain(|t|t["id"]!=id);
                    s.deletes.push(path.to_owned());
                    json!(true)
                }
                unexpected=>panic!("unexpected Freebox request {unexpected:?}")
            };
            Json(json!({"success":true,"result":result}))
        }
    });
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let client = HttpClient::new().unwrap();
    let op = || client.operation(Uuid::new_v4()).unwrap();
    assert!(test_connection(&op(), &config, None).await.is_err());
    for invalid in [
        settings(json!({"category":".."}), Value::Null, Value::Null),
        settings(
            json!({"category":"tv"}),
            Value::Null,
            json!("/disk/override"),
        ),
        settings(
            json!({"category":"freebox"}),
            Value::Null,
            json!("/disk/../other"),
        ),
        settings(
            json!({"category":"tv"}),
            json!({"category":"tv"}),
            Value::Null,
        ),
    ] {
        assert!(test_connection(&op(), &invalid, auth).await.is_err());
    }
    let explicit = settings(
        json!({"category":"freebox"}),
        Value::Null,
        json!("/disk/tv"),
    );
    assert_eq!(
        test_connection(&op(), &explicit, auth)
            .await
            .unwrap()
            .domains
            .len(),
        1
    );
    assert_eq!(
        test_connection(&op(), &config, auth)
            .await
            .unwrap()
            .domains
            .len(),
        2
    );
    for (hash, duplicate) in [(TV, false), (MOVIE, false), (TV, true)] {
        let (target, source) = if hash == TV {
            (
                MediaTarget::Episode(7),
                AddSource::Magnet(format!("magnet:?xt=urn:btih:{TV}")),
            )
        } else {
            (
                MediaTarget::Movie(7),
                AddSource::Torrent {
                    filename: "film.torrent".into(),
                    bytes: META.to_vec(),
                },
            )
        };
        let prepared = prepare(&op(), &config, target, source, true, Default::default())
            .await
            .unwrap();
        let outcome = submit(&op(), &config, auth, prepared).await.unwrap();
        assert_eq!(
            outcome,
            if duplicate {
                AddOutcome::AlreadyPresent { hash: hash.into() }
            } else {
                AddOutcome::Observed { hash: hash.into() }
            }
        );
    }
    {
        let mut fixture = state.lock().unwrap();
        assert_eq!(fixture.adds, 2);
        assert_eq!(
            fixture.patches,
            vec![json!({"status":"stopped","queue_pos":1})]
        );
        fixture.tasks[1]["rx_pct"] = json!(10000);
        fixture.tasks[1]["status"] = json!("seeding");
    }
    let tv = MediaTarget::Episode(7);
    let movie = MediaTarget::Movie(7);
    for (domain, hash, status) in [
        (MediaDomain::Tv, TV, DownloadStatus::Paused),
        (MediaDomain::Movies, MOVIE, DownloadStatus::Completed),
    ] {
        let rows = refresh_pages(&op(), &config, auth, domain).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].hash, hash);
        assert_eq!(rows[0].status, status);
        assert_eq!(rows[0].name, "[redacted] [redacted] [redacted]");
    }
    let files = details(&op(), &config, auth, &movie, MOVIE)
        .await
        .unwrap()
        .files;
    assert_eq!(files[0].name, "film.mkv");
    assert_eq!(
        control(
            &op(),
            &config,
            auth,
            &movie,
            TV,
            Control::Remove { delete_files: true }
        )
        .await,
        Err(QbitError::ScopeConflict)
    );
    assert!(state.lock().unwrap().deletes.is_empty());
    control(&op(), &config, auth, &tv, TV, Control::Resume)
        .await
        .unwrap();
    control(
        &op(),
        &config,
        auth,
        &movie,
        MOVIE,
        Control::Remove {
            delete_files: false,
        },
    )
    .await
    .unwrap();
    control(
        &op(),
        &config,
        auth,
        &tv,
        TV,
        Control::Remove { delete_files: true },
    )
    .await
    .unwrap();
    {
        let fixture = state.lock().unwrap();
        assert_eq!(fixture.deletes, ["downloads/11", "downloads/10/erase"]);
        assert!(fixture.tasks.is_empty());
        assert!(fixture.logouts >= 10);
    }
    for recent in [true, false] {
        let stop = Arc::new(tokio::sync::Notify::new());
        let (adds, patches) = {
            let mut s = state.lock().unwrap();
            s.tasks.clear();
            s.lose_reply = recent;
            s.interrupt = (!recent).then(|| stop.clone());
            (s.adds, s.patches.len())
        };
        let prepared = prepare(
            &op(),
            &config,
            MediaTarget::Episode(7),
            AddSource::Magnet(format!("magnet:?xt=urn:btih:{TV}")),
            recent,
            Default::default(),
        )
        .await
        .unwrap();
        // Only the serialized journal crosses the interruption.
        let journal = serde_json::to_vec(prepared.identity()).unwrap();
        if recent {
            assert_eq!(
                submit(&op(), &config, auth, prepared).await,
                Err(QbitError::MutationUnknown)
            );
        } else {
            let operation = op();
            tokio::select! {
                _ = stop.notified() => {},
                outcome = submit(&operation, &config, auth, prepared) => panic!("unexpected completion {outcome:?}"),
                _ = tokio::time::sleep(std::time::Duration::from_secs(3)) => panic!("add did not reach readback"),
            }
        }
        let identity = serde_json::from_slice(&journal).unwrap();
        state.lock().unwrap().tasks[0]["download_dir"] =
            json!(STANDARD.encode("/disk/downloads/TV"));
        assert_eq!(
            reconcile(&op(), &config, auth, &identity).await,
            Err(QbitError::ScopeConflict)
        );
        assert_eq!(state.lock().unwrap().patches.len(), patches);
        state.lock().unwrap().tasks[0]["download_dir"] =
            json!(STANDARD.encode("/disk/downloads/tv"));
        for _ in 0..2 {
            assert_eq!(
                reconcile(&op(), &config, auth, &identity).await.unwrap(),
                Reconciliation::Observed { hash: TV.into() }
            );
        }
        let s = state.lock().unwrap();
        assert_eq!(s.adds, adds + 1);
        assert_eq!(s.patches.len(), patches + 1);
        assert_eq!(
            s.patches[patches],
            if recent {
                json!({"status":"stopped","queue_pos":1})
            } else {
                json!({"status":"stopped"})
            }
        );
    }
    server.abort();
}
