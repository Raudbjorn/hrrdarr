//! Round trips start from each application's schema. Disabled clients never probe a daemon.
use super::{Value, field, json, response, write};

fn set(row: &mut Value, name: &str, value: Value) {
    let fields = row["fields"].as_array_mut().unwrap();
    fields
        .iter_mut()
        .find(|f| f["name"] == name)
        .unwrap_or_else(|| panic!("missing {name}"))["value"] = value;
}

fn check_schema(row: &Value, tv: bool) {
    let key = row["implementation"].as_str().unwrap();
    let contract = match key {
        "Vuze" => "Transmission",
        "TorrentDownloadStation" | "UsenetDownloadStation" => "DownloadStation",
        "TriblerDownloadClient" => "TriblerDownload",
        "TorrentFreeboxDownload" => "FreeboxDownload",
        "RQBit" => "RQbit",
        _ => key,
    };
    assert_eq!(row["configContract"], format!("{contract}Settings"));
    assert_eq!(row["name"], "");
    assert_eq!(row["enable"], false);
    assert_eq!(row["priority"], 1);
    assert_eq!(row["removeCompletedDownloads"], true);
    assert_eq!(row["removeFailedDownloads"], true);
    assert_eq!(row["presets"], json!([]));
    let usenet = matches!(
        key,
        "UsenetDownloadStation"
            | "UsenetBlackhole"
            | "Sabnzbd"
            | "Nzbget"
            | "NzbVortex"
            | "Pneumatic"
    );
    assert_eq!(row["protocol"], if usenet { "usenet" } else { "torrent" });
    let fields = row["fields"].as_array().unwrap();
    let names = fields
        .iter()
        .enumerate()
        .map(|(i, f)| {
            assert_eq!(f["order"], i, "{key}");
            let name = f["name"].as_str().unwrap();
            if matches!(
                name,
                "password" | "secretToken" | "appToken" | "apiKey" | "appId" | "username"
            ) {
                assert!(f["value"].is_null(), "{key} {name}");
            }
            if f["type"] == "select" {
                assert!(
                    !f["selectOptions"].as_array().unwrap().is_empty(),
                    "{key} {name}"
                );
            }
            name
        })
        .collect::<Vec<_>>()
        .join(" ");
    let (category, imported, directory, priorities) = if tv {
        (
            "tvCategory",
            "tvImportedCategory",
            "tvDirectory",
            "recentTvPriority olderTvPriority",
        )
    } else {
        (
            "movieCategory",
            "movieImportedCategory",
            "movieDirectory",
            "recentMoviePriority olderMoviePriority",
        )
    };
    let basic = "host port useSsl urlBase";
    let login = "username password";
    let expected = match key {
        "QBittorrent" => {
            assert_eq!(field(row, category), if tv { "tv-sonarr" } else { "radarr" });
            let extra = if tv { " addSeriesTags seedTimeType" } else { "" };
            format!("{basic} apiKey {login} {category} {imported} {priorities} initialState sequentialOrder firstAndLast contentLayout{extra}")
        },
        "Sabnzbd" => {
            assert_eq!(field(row, category), if tv { "tv" } else { "movies" });
            assert_eq!(field(row, priorities.split_once(' ').unwrap().0), -100);
            format!("{basic} apiKey {login} {category} {priorities}")
        }
        "Nzbget" => {
            assert_eq!(field(row, category), if tv { "tv" } else { "Movies" });
            format!("{basic} {login} {category} {priorities} addPaused")
        }
        "NzbVortex" => {
            assert_eq!(field(row, "tvCategory"), if tv { "TV Shows" } else { "Movies" });
            format!("host port urlBase apiKey tvCategory {priorities}")
        }
        "TorrentDownloadStation" | "UsenetDownloadStation" => format!("host port useSsl {login} tvCategory tvDirectory"),
        "Transmission" | "Vuze" => format!("{basic} {login} {category} {imported} {directory} {priorities} addPaused"),
        "RTorrent" => {
            let recent_field = fields
                .iter()
                .find(|f| f["name"] == priorities.split_once(' ').unwrap().0)
                .unwrap();
            let options = recent_field["selectOptions"].as_array().unwrap();
            assert_eq!(options.len(), 4);
            assert_eq!(options[0]["value"], 0);
            assert_eq!(options[0]["name"], if tv { "VeryLow" } else { "DoNotDownload" });
            assert_eq!(options[1]["value"], 1);
            assert_eq!(options[1]["name"], "Low");
            assert!(options.iter().all(|opt| opt.get("isDisabled").is_none()));
            format!("{basic} {login} {category} {imported} {directory} {priorities} addStopped")
        }
        "UTorrent" => {
            assert!(field(row, "urlBase").is_null());
            format!("{basic} {login} {category} {imported} {priorities} intialState")
        }
        "Deluge" => format!("{basic} password {category} {imported} {priorities} addPaused downloadDirectory completedDirectory"),
        "Hadouken" => format!("{basic} {login} category"),
        "Flood" => {
            let additional = fields
                .iter()
                .find(|f| f["name"] == "additionalTags")
                .unwrap();
            let options = additional["selectOptions"].as_array().unwrap();
            assert_eq!(options.len(), 7);
            assert_eq!(options[0]["name"], if tv { "TitleSlug" } else { "Collection" });
            assert_eq!(options[6]["name"], if tv { "Network" } else { "Studio" });
            assert!(options.iter().all(|opt| opt.get("isDisabled").is_none()));
            let start = if tv { "startOnAdd" } else { "addPaused" };
            format!("{basic} {login} destination tags postImportTags additionalTags {start}")
        }
        "TorrentFreeboxDownload" => "host port useSsl apiUrl appId appToken destinationDirectory category recentPriority olderPriority addPaused".to_owned(),
        "TriblerDownloadClient" if tv => format!("{basic} apiKey tvCategory tvDirectory anonymityLevel safeSeeding"),
        "Aria2" => "host port rpcPath useSsl secretToken directory category".to_owned(),
        "RQBit" => format!("{basic} downloadRoot category"),
        "Pneumatic" => "nzbFolder strmFolder category".to_owned(),
        "UsenetBlackhole" => "nzbFolder watchFolder category".to_owned(),
        "TorrentBlackhole" => "torrentFolder watchFolder saveMagnetFiles magnetFileExtension readOnly category".to_owned(),
        _ => panic!("Unexpected download client {key}"),
    };
    assert_eq!(names, expected, "{key}");
}

pub(super) async fn check(client: &reqwest::Client, base: &str, api: &str, tv: bool) {
    let url = format!("{api}/downloadclient");
    let schema = response(client, &format!("{url}/schema"), 200).await;
    let rows = schema.as_array().unwrap();
    assert_eq!(rows.len(), if tv { 20 } else { 19 });
    let port = reqwest::Url::parse(base).unwrap().port().unwrap();
    let (domain, sibling, recent, older, imported, directory) = if tv {
        (
            "tv",
            "movies",
            "recentTvPriority",
            "olderTvPriority",
            "tvImportedCategory",
            "tvDirectory",
        )
    } else {
        (
            "movies",
            "tv",
            "recentMoviePriority",
            "olderMoviePriority",
            "movieImportedCategory",
            "movieDirectory",
        )
    };
    for row in rows {
        check_schema(row, tv);
        let key = row["implementation"].as_str().unwrap();
        let mut draft = row.clone();
        draft["name"] = json!(format!("Contract {key}"));
        let credentials: &[&str] = match key {
            "QBittorrent" | "Sabnzbd" | "NzbVortex" | "TriblerDownloadClient" => &["apiKey"],
            "Aria2" => &["secretToken"],
            "Deluge" => &["password"],
            "TorrentFreeboxDownload" => &["appId", "appToken"],
            "UsenetBlackhole" | "TorrentBlackhole" | "Pneumatic" | "RQBit" => &[],
            _ => &["username", "password"],
        };
        for name in credentials {
            set(&mut draft, name, json!(format!("fixture-sentinel-{name}")));
        }
        if key.ends_with("Blackhole") || key == "Pneumatic" {
            let tree = std::env::temp_dir().join(format!("client-fields-{}", uuid::Uuid::new_v4()));
            set(
                &mut draft,
                if key == "TorrentBlackhole" {
                    "torrentFolder"
                } else {
                    "nzbFolder"
                },
                json!(tree.join("drop")),
            );
            set(
                &mut draft,
                if key == "Pneumatic" {
                    "strmFolder"
                } else {
                    "watchFolder"
                },
                json!(tree.join("watch")),
            );
        } else {
            set(&mut draft, "host", json!("127.0.0.1"));
            set(&mut draft, "port", json!(port));
        }
        if matches!(
            key,
            "UsenetBlackhole" | "TorrentBlackhole" | "Pneumatic" | "RQBit" | "Aria2"
        ) {
            assert_eq!(field(&draft, "category"), domain);
            if key == "RQBit" {
                // Reasoning: RQBit downloadRoot is now optional (#900); test both omitted and explicit.
                let omitted = write(client.post(&url), draft.clone(), 201).await;
                assert!(field(&omitted, "downloadRoot").is_null());
                let omitted_detail = format!("{url}/{}", omitted["id"]);
                assert_eq!(
                    client
                        .delete(&omitted_detail)
                        .send()
                        .await
                        .unwrap()
                        .status(),
                    200
                );
                set(&mut draft, "downloadRoot", json!("/downloads"));
            }
            if tv {
                draft["fields"]
                    .as_array_mut()
                    .unwrap()
                    .retain(|f| f["name"] != "category");
            } else {
                set(&mut draft, "category", json!("custom"));
            }
        }
        match key {
            "QBittorrent" => {
                set(&mut draft, "initialState", json!(1));
                set(&mut draft, "contentLayout", json!(2));
                if tv {
                    set(&mut draft, "seedTimeType", json!(1));
                    set(&mut draft, "addSeriesTags", json!(true));
                } else {
                    let mut bad = draft.clone();
                    bad["fields"]
                        .as_array_mut()
                        .unwrap()
                        .push(json!({"name":"seedTimeType","value":1}));
                    write(client.post(&url), bad, 400).await;
                }
            }
            "Nzbget" => {
                set(&mut draft, recent, json!(900));
                set(&mut draft, older, json!(-50));
            }
            "NzbVortex" | "Sabnzbd" => {
                set(&mut draft, recent, json!(1));
                set(&mut draft, older, json!(-1));
            }
            "UTorrent" => set(&mut draft, "intialState", json!(2)),
            "Deluge" => {
                set(&mut draft, "downloadDirectory", json!("/work"));
                set(&mut draft, "completedDirectory", json!("/done"));
            }
            "Transmission" | "Vuze" => set(&mut draft, imported, json!("finished")),
            "RTorrent" => {
                set(&mut draft, directory, json!("/work"));
                set(&mut draft, recent, json!(3));
                set(&mut draft, older, json!(0));
                set(&mut draft, "addStopped", json!(true));
            }
            "TriblerDownloadClient" => {
                set(&mut draft, "tvDirectory", json!("/work"));
                set(&mut draft, "anonymityLevel", json!(2));
                set(&mut draft, "safeSeeding", json!(false));
            }
            "UsenetDownloadStation" | "TorrentDownloadStation" => {
                set(&mut draft, "tvCategory", json!(domain));
                set(
                    &mut draft,
                    "tvDirectory",
                    json!(if key == "UsenetDownloadStation" {
                        "/share/NZBs"
                    } else {
                        "/share/Torrents"
                    }),
                );
            }
            "Aria2" => {
                set(&mut draft, "directory", json!("/aria2/custom"));
            }
            "TorrentBlackhole" => {
                set(&mut draft, "saveMagnetFiles", json!(true));
                set(&mut draft, "magnetFileExtension", json!(".mgn"));
                set(&mut draft, "readOnly", json!(false));
            }
            "TorrentFreeboxDownload" => set(&mut draft, "category", json!(domain)),
            "Flood" => {
                let primary = if tv { "sonarr" } else { "radarr" };
                set(&mut draft, "destination", json!("/flood/out"));
                set(&mut draft, "tags", json!([primary, "extra"]));
                set(&mut draft, "postImportTags", json!(["done", "archived"]));
                set(&mut draft, "additionalTags", json!([0, 1, 4]));
                set(
                    &mut draft,
                    if tv { "startOnAdd" } else { "addPaused" },
                    json!(!tv),
                );
            }
            _ => {}
        }
        let mut saved = write(client.post(&url), draft, 201).await;
        assert!(!saved.to_string().contains("fixture-sentinel"));
        for name in credentials {
            assert_eq!(field(&saved, name), "********", "{key} {name}");
        }
        let detail = format!("{url}/{}", saved["id"]);
        assert_eq!(response(client, &detail, 200).await, saved, "{key}");
        // Reasoning: rTorrent now accepts priority 0 (VeryLow/DoNotDownload) and 1 (Low),
        // and Flood now accepts multi-tag arrays (#900); test out-of-range priority 4 and empty tags [].
        let invalid = match key {
            "QBittorrent" => Some(("initialState", json!(3))),
            "UTorrent" => Some(("intialState", json!(4))),
            "RTorrent" => Some((older, json!(4))),
            "UsenetDownloadStation" | "TorrentDownloadStation" => {
                Some(("tvDirectory", json!("/share/../other")))
            }
            "Nzbget" => Some((recent, json!(1))),
            "NzbVortex" => Some((older, json!(2))),
            "Flood" => Some(("tags", json!([]))),
            "TorrentBlackhole" => Some(("magnetFileExtension", json!(".exe"))),
            "RQBit" => Some(("downloadRoot", json!("/downloads/../other"))),
            "Aria2" | "Pneumatic" | "UsenetBlackhole" => Some(("category", json!("../other"))),
            _ => None,
        };
        if let Some((name, value)) = invalid {
            let mut bad = saved.clone();
            set(&mut bad, name, value);
            write(client.put(&detail), bad, 400).await;
            assert_eq!(response(client, &detail, 200).await, saved);
        }
        saved["priority"] = json!(3);
        assert_eq!(
            write(client.put(&detail), saved.clone(), 202).await,
            saved,
            "{key}"
        );
        let native = response(client, &format!("{base}/api/v1/providers"), 200).await;
        let provider = native["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == saved["name"])
            .unwrap();
        assert_eq!(provider["priority"], 3);
        assert_eq!(provider["has_credentials"], !credentials.is_empty());
        let settings = &provider["settings"];
        let scope = &settings[domain];
        assert!(settings[sibling].is_null() && scope.is_object());
        match key {
            "UsenetBlackhole" | "TorrentBlackhole" | "Pneumatic" | "RQBit" | "Aria2" => {
                let category = if tv { domain } else { "custom" };
                assert_eq!(scope["category"], category);
                assert_eq!(field(&saved, "category"), category);
                if key == "RQBit" {
                    assert_eq!(field(&saved, "downloadRoot"), "/downloads");
                }
                if key == "Aria2" {
                    assert_eq!(scope["directory"], "/aria2/custom");
                    assert_eq!(field(&saved, "directory"), "/aria2/custom");
                }
                if key == "TorrentBlackhole" {
                    assert_eq!(settings["magnet_file_extension"], ".mgn");
                    assert_eq!(settings["read_only"], false);
                    assert_eq!(field(&saved, "magnetFileExtension"), ".mgn");
                    assert_eq!(field(&saved, "readOnly"), false);
                }
            }
            "QBittorrent" => {
                assert_eq!(scope["initial_state"], "forced");
                assert_eq!(scope["content_layout"], "subfolder");
                assert_eq!(scope["use_inactive_seeding_time"] == true, tv);
                assert_eq!(scope["add_tags"], tv);
            }
            "Nzbget" => {
                assert_eq!(scope["recent_priority"], "force");
                assert_eq!(scope["older_priority"], "low");
            }
            "NzbVortex" | "Sabnzbd" => {
                assert_eq!(scope["recent_priority"], "high");
                assert_eq!(scope["older_priority"], "low");
            }
            "Transmission" | "Vuze" => assert_eq!(scope["imported_category"], "finished"),
            "UsenetDownloadStation" => {
                assert_eq!(scope["directory"], "/share/NZBs");
                assert_eq!(field(&saved, "tvDirectory"), "/share/NZBs");
            }
            "TorrentDownloadStation" => {
                assert_eq!(scope["directory"], "/share/Torrents");
                assert_eq!(field(&saved, "tvDirectory"), "/share/Torrents");
            }
            "RTorrent" => {
                assert_eq!(scope["recent_priority"], "first");
                assert_eq!(scope["older_priority"], "very_low");
                assert_eq!(scope["add_paused"], true);
                assert_eq!(scope["directory"], "/work");
            }
            "Deluge" => {
                assert_eq!(scope["directory"], "/work");
                assert_eq!(scope["completed_directory"], "/done");
            }
            "UTorrent" => assert_eq!(scope["utorrent_initial_state"], "paused"),
            "TriblerDownloadClient" => {
                assert_eq!(settings["directory"], "/work");
                assert_eq!(settings["anonymity_level"], 2);
                assert_eq!(settings["safe_seeding"], false);
            }
            "Flood" => {
                assert_eq!(scope["category"], if tv { "sonarr" } else { "radarr" });
                assert_eq!(scope["extra_tags"], json!(["extra"]));
                assert_eq!(scope["imported_category"], "done");
                assert_eq!(scope["extra_imported_tags"], json!(["archived"]));
                assert_eq!(scope["directory"], "/flood/out");
                assert_eq!(scope["additional_tags"], json!([0, 1, 4]));
                assert_eq!(scope["add_paused"], true);
                assert_eq!(
                    *field(&saved, "tags"),
                    json!([if tv { "sonarr" } else { "radarr" }, "extra"])
                );
                assert_eq!(
                    *field(&saved, "postImportTags"),
                    json!(["done", "archived"])
                );
                assert_eq!(field(&saved, "destination"), "/flood/out");
                assert_eq!(*field(&saved, "additionalTags"), json!([0, 1, 4]));
            }
            _ => {}
        }
        assert_eq!(client.delete(&detail).send().await.unwrap().status(), 200);
        if key == "TorrentDownloadStation" && !tv {
            // Movie V3 mount accepts movieDirectory as an alias and rejects sending both.
            let mut movie_alias = row.clone();
            movie_alias["name"] = json!("Contract TorrentDownloadStation MovieDir");
            set(&mut movie_alias, "host", json!("127.0.0.1"));
            set(&mut movie_alias, "port", json!(port));
            set(
                &mut movie_alias,
                "username",
                json!("fixture-sentinel-username"),
            );
            set(
                &mut movie_alias,
                "password",
                json!("fixture-sentinel-password"),
            );
            set(&mut movie_alias, "tvCategory", json!("movies"));
            movie_alias["fields"]
                .as_array_mut()
                .unwrap()
                .push(json!({"name": "movieDirectory", "value": "/share/Films"}));
            let created = write(client.post(&url), movie_alias.clone(), 201).await;
            assert_eq!(field(&created, "tvDirectory"), "/share/Films");
            let mut both = movie_alias;
            set(&mut both, "tvDirectory", json!("/share/Other"));
            write(client.post(&url), both, 400).await;
            assert_eq!(
                client
                    .delete(format!("{url}/{}", created["id"]))
                    .send()
                    .await
                    .unwrap()
                    .status(),
                200
            );
        }
    }
    // A native reverse proxy may expose the Web UI without the V3 /gui suffix.
    let endpoint = format!("{base}/legacy-sentinel");
    let mut settings =
        json!({"implementation":"utorrent","endpoint":endpoint,"tv":null,"movies":null});
    settings[domain] = json!({"category":"owned"});
    let created = write(
        client.post(format!("{base}/api/v1/providers")),
        json!({"name":"Legacy proxy","enabled":false,"priority":1,"settings":settings}),
        201,
    )
    .await;
    let mut row = response(client, &url, 200).await[0].clone();
    assert!(!row.to_string().contains("legacy-sentinel"));
    row["priority"] = json!(2);
    let detail = format!("{url}/{}", row["id"]);
    write(client.put(&detail), row, 202).await;
    let native_url = format!(
        "{base}/api/v1/providers/{}",
        created["id"].as_str().unwrap()
    );
    assert_eq!(
        response(client, &native_url, 200).await["settings"]["endpoint"],
        endpoint
    );
    assert_eq!(client.delete(&detail).send().await.unwrap().status(), 200);
    assert_eq!(response(client, &url, 200).await, json!([]));
}
