use super::{field, response, write};
use serde_json::{Value, json};

fn check_schema(template: &Value, tv: bool) {
    let key = template["implementation"].as_str().unwrap();
    let protocol = if matches!(key, "Newznab" | "Fanzub") {
        "usenet"
    } else {
        "torrent"
    };
    assert_eq!(template["configContract"], format!("{key}Settings"));
    assert_eq!(template["protocol"], protocol);
    assert_eq!(template["supportsRss"], true);
    assert_eq!(
        template["supportsSearch"],
        !matches!(key, "TorrentRssIndexer" | "IPTorrents" | "Torrentleech")
    );
    assert_eq!(template["priority"], 25);
    for enabled in [
        "enableRss",
        "enableAutomaticSearch",
        "enableInteractiveSearch",
    ] {
        assert_eq!(template[enabled], matches!(key, "Fanzub" | "TorrentPotato"));
    }
    let prefix = match key {
        "Newznab" | "Torznab" => {
            assert_eq!(field(template, "apiPath"), "/api");
            assert_eq!(
                template["fields"][3]["selectOptionsProviderAction"],
                "newznabCategories"
            );
            if tv {
                assert_eq!(field(template, "categories"), &json!([5030, 5040]));
                "baseUrl apiPath apiKey categories animeCategories animeStandardFormatSearch additionalParameters multiLanguages failDownloads"
            } else {
                assert_eq!(
                    field(template, "categories"),
                    &json!([2000, 2010, 2020, 2030, 2040, 2045, 2050, 2060])
                );
                if key == "Torznab" {
                    let jackett = &template["presets"][0];
                    assert_eq!(jackett["name"], "Jackett");
                    assert_eq!(jackett["protocol"], "torrent");
                    assert_eq!(
                        field(jackett, "baseUrl"),
                        "http://localhost:9117/api/v2.0/indexers/YOURINDEXER/results/torznab/"
                    );
                }
                "baseUrl apiPath apiKey categories additionalParameters multiLanguages failDownloads removeYear"
            }
        }
        "FileList" => {
            if tv {
                assert_eq!(field(template, "categories"), &json!([23, 21, 27]));
                "username passkey baseUrl categories animeCategories multiLanguages failDownloads"
            } else {
                assert_eq!(template["implementationName"], "FileList.io");
                assert_eq!(field(template, "categories"), &json!([1, 4, 19, 6]));
                "username passkey baseUrl categories multiLanguages failDownloads"
            }
        }
        "HDBits" => {
            "baseUrl username apiKey categories codecs mediums multiLanguages failDownloads"
        }
        // Reasoning: #899 added TorrentRssIndexer detection fields (parseSeedersInDescription,
        // sizeElementName) and extended multiLanguages/failDownloads across all 12 indexers.
        "TorrentRssIndexer" => {
            "baseUrl cookie allowZeroSize parseSeedersInDescription sizeElementName multiLanguages failDownloads"
        }
        "IPTorrents" => "baseUrl multiLanguages failDownloads",
        "Nyaa" if tv => {
            "baseUrl animeStandardFormatSearch additionalParameters multiLanguages failDownloads"
        }
        "Nyaa" => "baseUrl additionalParameters multiLanguages failDownloads",
        "BroadcastheNet" | "Torrentleech" if tv => "baseUrl apiKey multiLanguages failDownloads",
        "Fanzub" if tv => "baseUrl animeStandardFormatSearch multiLanguages failDownloads",
        "PassThePopcorn" if !tv => "baseUrl aPIUser aPIKey multiLanguages failDownloads",
        "TorrentPotato" if !tv => "baseUrl user passkey multiLanguages failDownloads",
        _ => panic!("unexpected indexer {key}"),
    };
    let mut expected: Vec<_> = prefix.split_whitespace().collect();
    if protocol == "torrent" {
        expected.push("minimumSeeders");
        assert_eq!(field(template, "minimumSeeders"), 1);
        // Prowlarr copies these from the schema and fails without them (#401).
        expected.extend(["seedCriteria.seedRatio", "seedCriteria.seedTime"]);
        if tv {
            expected.extend([
                "seedCriteria.seasonPackSeedGoal",
                "seedCriteria.seasonPackSeedRatio",
                "seedCriteria.seasonPackSeedTime",
                // Reasoning: #899 extended torrent grab-time hash/extension policies to all 10 torrent indexers.
                "rejectBlocklistedTorrentHashesWhileGrabbing",
                "rejectTorrentFilesWithBlockedExtensionsWhileGrabbing",
            ]);
        } else {
            expected.extend([
                "rejectBlocklistedTorrentHashesWhileGrabbing",
                "requiredFlags",
            ]);
            let flags = template["fields"].as_array().unwrap().last().unwrap();
            let ids: Vec<_> = flags["selectOptions"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v["value"].as_i64().unwrap())
                .collect();
            assert_eq!(ids, [1, 2, 4, 8, 16, 32, 128, 256, 512, 2048]);
        }
    }
    let fields = template["fields"].as_array().unwrap();
    assert_eq!(fields.len(), expected.len(), "{key}");
    for (i, (f, name)) in fields.iter().zip(expected).enumerate() {
        assert_eq!(f["name"], name, "{key}");
        assert_eq!(f["order"], i);
    }
}

pub(super) async fn check(client: &reqwest::Client, base: &str, api: &str, tv: bool) {
    let url = format!("{api}/indexer");
    let schema = response(client, &format!("{url}/schema"), 200).await;
    let templates = schema.as_array().unwrap();
    let domain = if tv { "tv" } else { "movies" };
    let native_url = format!("{base}/api/v1/providers?media_type={domain}");
    let names: Vec<_> = templates
        .iter()
        .map(|t| t["implementation"].as_str().unwrap())
        .collect();
    if tv {
        assert_eq!(
            names,
            [
                "BroadcastheNet",
                "Fanzub",
                "FileList",
                "HDBits",
                "IPTorrents",
                "Newznab",
                "Nyaa",
                "TorrentRssIndexer",
                "Torrentleech",
                "Torznab"
            ]
        );
    } else {
        assert_eq!(
            names,
            [
                "FileList",
                "HDBits",
                "IPTorrents",
                "Newznab",
                "Nyaa",
                "PassThePopcorn",
                "TorrentRssIndexer",
                "TorrentPotato",
                "Torznab"
            ]
        );
    }
    for template in templates {
        check_schema(template, tv);
        let key = template["implementation"].as_str().unwrap();
        // Disabled drafts exercise every adapter without contacting external catalog hosts.
        let mut draft = template.clone();
        draft["name"] = json!(format!("Fixture {key}"));
        draft["enableRss"] = json!(false);
        draft["enableAutomaticSearch"] = json!(false);
        draft["enableInteractiveSearch"] = json!(false);
        for f in draft["fields"].as_array_mut().unwrap() {
            f["value"] = match f["name"].as_str().unwrap() {
                "baseUrl" => json!(format!("{base}/feed/0a1b2c3d4e5f6a7b")),
                "apiPath" if key == "Newznab" => json!("/proxy/v2/api"),
                "categories" if key == "HDBits" => json!("1, 3"),
                "categories" if key == "FileList" => json!(24),
                "minimumSeeders" => json!("2"),
                "apiKey" | "aPIKey" | "passkey" => json!("fixture-hidden-key"),
                "username" | "user" | "aPIUser" => json!("fixture-hidden-user"),
                "cookie" => json!("session=fixture-hidden-cookie"),
                "additionalParameters" => json!("&extra=fixture-hidden-parameter"),
                _ => continue,
            };
        }
        let mut row = write(client.post(&url), draft, 201).await;
        let detail = format!("{url}/{}", row["id"]);
        assert!(!row.to_string().contains("fixture-hidden-"), "{key}");
        assert!(!row.to_string().contains("0a1b2c3d4e5f6a7b"), "{key}");
        assert_eq!(response(client, &detail, 200).await, row);
        if row["protocol"] == "torrent" {
            assert_eq!(field(&row, "minimumSeeders"), 2);
        }
        match key {
            "HDBits" => assert_eq!(field(&row, "categories"), &json!([1, 3])),
            "FileList" => assert_eq!(field(&row, "categories"), &json!([24])),
            // A path that may hold a private token is visibly withheld (#420).
            "Newznab" | "Torznab" => {
                assert_eq!(field(&row, "baseUrl"), base);
                assert_eq!(field(&row, "apiPath"), "********");
            }
            "TorrentRssIndexer" => {
                assert_eq!(field(&row, "baseUrl"), &json!(format!("{base}/********")));
            }
            _ => {}
        }
        // Post the masked response back. Every supported non-default filter must survive
        // a native read, including the fields which native serde omits when empty.
        let updates = [
            ("allowZeroSize", "allow_zero_size", json!(true)),
            (
                "parseSeedersInDescription",
                "parse_seeders_in_description",
                json!(true),
            ),
            ("sizeElementName", "size_element_name", json!("customSize")),
            ("multiLanguages", "multi_languages", json!([1, 2])),
            ("failDownloads", "fail_downloads", json!([0, 1])),
            (
                "rejectBlocklistedTorrentHashesWhileGrabbing",
                "reject_blocklisted_hashes",
                json!(true),
            ),
            (
                "rejectTorrentFilesWithBlockedExtensionsWhileGrabbing",
                "reject_blocked_extensions",
                json!(true),
            ),
            (
                "animeCategories",
                "anime_categories",
                if key == "FileList" {
                    json!([24])
                } else {
                    json!([5070])
                },
            ),
            (
                "animeStandardFormatSearch",
                "anime_standard_format_search",
                json!(true),
            ),
            ("codecs", "codecs", json!([1, 5])),
            ("mediums", "mediums", json!([3, 6])),
            ("minimumSeeders", "minimum_seeders", json!(4)),
            ("removeYear", "remove_year", json!(true)),
            ("requiredFlags", "required_flags", json!([1, 32])),
        ];
        let mut changed = vec![];
        for (wire, column, value) in updates {
            if let Some(item) = row["fields"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|f| f["name"] == wire)
            {
                item["value"] = value.clone();
                changed.push((column, value));
            }
        }
        let saved = write(client.put(&detail), row.clone(), 202).await;
        assert_eq!(saved, row, "{key}");
        let native = response(client, &native_url, 200).await;
        let settings = &native["items"][0]["settings"];
        let suffix = match key {
            "Newznab" => "/proxy/v2/api",
            "Torznab" => "/api",
            "FileList" => "/api.php",
            "HDBits" => "/api/torrents",
            "PassThePopcorn" => "/torrents.php",
            _ => "",
        };
        assert_eq!(
            settings["endpoint"],
            format!("{base}/feed/0a1b2c3d4e5f6a7b{suffix}"),
            "{key}"
        );
        for (column, value) in changed {
            assert_eq!(settings[domain][column], value, "{key} {column}");
        }
        if key == "Torznab" {
            let foreign = if tv {
                json!({"name":"requiredFlags","value":[8]})
            } else {
                json!({"name":"animeCategories","value":[5070]})
            };
            row["fields"].as_array_mut().unwrap().push(foreign);
            write(client.put(&detail), row, 400).await;
            assert_eq!(response(client, &detail, 200).await, saved);
        }
        assert_eq!(client.delete(&detail).send().await.unwrap().status(), 200);
    }
}

/// Clients copy an indexer to another instance, and Prowlarr finds its own by address (#420).
pub(super) async fn addresses(client: &reqwest::Client, base: &str, api: &str, tv: bool) {
    let url = format!("{api}/indexer");
    let draft = |base: &str, path: Value| {
        json!({"name":"Address","implementation":"Newznab","enableRss":false,"fields":[
            {"name":"baseUrl","value":base},{"name":"apiPath","value":path},
            {"name":"categories","value":[if tv { 5030 } else { 2000 }]}]})
    };
    for (sent, path, shown, shown_path) in [
        ("", json!("/api"), "", json!("/api")),
        ("/1/", json!("/api"), "/1/", json!("/api")),
        (
            "/prowlarr/27/",
            json!("/api"),
            "/prowlarr/27/",
            json!("/api"),
        ),
        ("/nz", json!(null), "/nz", json!(null)),
        ("/nz/api", json!(null), "/nz/", json!("/api")),
        ("/proxy/api/api", json!(null), "/proxy/api/api", json!(null)),
        (
            "/indexers/v2.0/",
            json!("/api"),
            "/indexers/v2.0/",
            json!("/api"),
        ),
        ("/3fA9c2/", json!("/api"), "", json!("********")),
        ("/secrettoken/", json!("/api"), "", json!("********")),
        ("/123456/", json!("/api"), "", json!("********")),
        ("/a1b2c3/", json!("/api"), "", json!("********")),
        ("/abcdefghijklmnopqrst", json!(null), "", json!("********")),
    ] {
        let created = write(
            client.post(&url),
            draft(&format!("{base}{sent}"), path),
            201,
        )
        .await;
        assert_eq!(field(&created, "baseUrl"), &json!(format!("{base}{shown}")));
        assert_eq!(field(&created, "apiPath"), &shown_path);
        let detail = format!("{url}/{}", created["id"]);
        let kept = write(client.put(&detail), created.clone(), 202).await;
        assert_eq!(kept, created);
        // A copy either has the real address or is refused; it never gets a shortened one.
        let mut copy = created.clone();
        copy["id"] = json!(0);
        copy["name"] = json!("Address copy");
        if shown_path == "********" {
            let refused = write(client.post(&url), copy, 400).await;
            assert_eq!(refused[0]["propertyName"], "apiPath");
            assert_eq!(refused[0]["errorCode"], "endpoint_path_withheld");
            // The mask does not carry the stored path to another host either.
            let mut moved = created.clone();
            moved["fields"][0]["value"] = json!("http://192.0.2.1");
            write(client.put(&detail), moved, 400).await;
        } else {
            let copied = write(client.post(&url), copy, 201).await;
            assert_eq!(field(&copied, "baseUrl"), field(&created, "baseUrl"));
            assert_eq!(field(&copied, "apiPath"), field(&created, "apiPath"));
            let copied = format!("{url}/{}", copied["id"]);
            assert_eq!(client.delete(copied).send().await.unwrap().status(), 200);
        }
        assert_eq!(client.delete(&detail).send().await.unwrap().status(), 200);
    }
}

/// The bodies Prowlarr builds from the schema, first without and then with an id (#401).
pub(super) async fn prowlarr(client: &reqwest::Client, base: &str, api: &str, tv: bool) {
    let url = format!("{api}/indexer");
    let schema = response(client, &format!("{url}/schema"), 200).await;
    let torznab = schema
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["implementation"] == "Torznab")
        .unwrap();
    let mut wanted = vec![
        "baseUrl",
        "apiPath",
        "apiKey",
        "categories",
        "minimumSeeders",
        "seedCriteria.seedRatio",
        "seedCriteria.seedTime",
        "multiLanguages",
        "failDownloads",
        "rejectBlocklistedTorrentHashesWhileGrabbing",
        "rejectTorrentFilesWithBlockedExtensionsWhileGrabbing",
        "additionalParameters",
    ];
    wanted.extend(if tv {
        vec![
            "animeCategories",
            "animeStandardFormatSearch",
            "seedCriteria.seasonPackSeedTime",
        ]
    } else {
        vec!["removeYear", "requiredFlags"]
    });
    let address = format!("{base}/27/");
    let build = |id: i64, ratio: Value, minutes: Value| {
        let fields = torznab["fields"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|f| wanted.contains(&f["name"].as_str().unwrap()))
            .cloned()
            .map(|mut f| {
                let value = match f["name"].as_str().unwrap() {
                    "baseUrl" => json!(address),
                    "apiPath" => json!("/api"),
                    "apiKey" => json!("fixture-value"),
                    "categories" => json!([if tv { 5030 } else { 2000 }]),
                    "minimumSeeders" => json!(2),
                    "multiLanguages" => json!(["2", "1"]),
                    "failDownloads" => json!([0, 1]),
                    "rejectBlocklistedTorrentHashesWhileGrabbing"
                    | "rejectTorrentFilesWithBlockedExtensionsWhileGrabbing" => json!(true),
                    "seedCriteria.seedRatio" => ratio.clone(),
                    "seedCriteria.seedTime" | "seedCriteria.seasonPackSeedTime" => minutes.clone(),
                    _ => return f,
                };
                f["value"] = value;
                f
            })
            .collect::<Vec<_>>();
        json!({"id":id,"name":"Tracker (Prowlarr)","enableRss":false,"enableAutomaticSearch":false,
            "enableInteractiveSearch":false,"priority":25,"implementation":"Torznab",
            "implementationName":null,"infoLink":null,"configContract":"TorznabSettings",
            "tags":[],"fields":fields})
    };
    let created = write(client.post(&url), build(0, json!(1.5), json!(90)), 201).await;
    let id = created["id"].as_i64().unwrap();
    let detail = format!("{url}/{id}");
    // Prowlarr leaves an indexer alone only when it reads back what it wrote.
    for (name, value) in [
        ("baseUrl", json!(address)),
        ("apiPath", json!("/api")),
        ("apiKey", json!("********")),
        ("minimumSeeders", json!(2)),
        ("multiLanguages", json!([2, 1])),
        ("failDownloads", json!([0, 1])),
        ("rejectBlocklistedTorrentHashesWhileGrabbing", json!(true)),
        ("seedCriteria.seedRatio", json!(1.5)),
        ("seedCriteria.seedTime", json!(90)),
    ] {
        assert_eq!(field(&created, name), &value, "{name}");
    }
    // An edit that does not mention the limits keeps them; null clears them.
    let mut partial = created.clone();
    partial["priority"] = json!(30);
    partial["fields"]
        .as_array_mut()
        .unwrap()
        .retain(|f| !f["name"].as_str().unwrap().starts_with("seedCriteria."));
    let kept = write(client.put(&detail), partial, 202).await;
    assert_eq!(field(&kept, "multiLanguages"), &json!([2, 1]));
    assert_eq!(field(&kept, "failDownloads"), &json!([0, 1]));
    if tv {
        assert_eq!(
            field(
                &kept,
                "rejectTorrentFilesWithBlockedExtensionsWhileGrabbing"
            ),
            true
        );
    }
    assert_eq!(field(&kept, "seedCriteria.seedRatio"), 1.5);
    let cleared = write(
        client.put(&detail),
        build(id, json!(null), json!(null)),
        202,
    )
    .await;
    assert!(field(&cleared, "seedCriteria.seedRatio").is_null());
    assert!(field(&cleared, "seedCriteria.seedTime").is_null());
    for (name, value) in [
        ("seedCriteria.seedRatio", json!(0)),
        ("seedCriteria.seedTime", json!(1.5)),
        ("multiLanguages", json!([999])),
        ("multiLanguages", json!(["2", 2])),
        ("multiLanguages", json!(["invalid"])),
        ("failDownloads", json!([3])),
    ] {
        let mut bad = build(id, json!(null), json!(null));
        for f in bad["fields"].as_array_mut().unwrap() {
            if f["name"] == name {
                f["value"] = value.clone();
            }
        }
        let refused = write(client.put(&detail), bad, 400).await;
        assert_eq!(refused[0]["propertyName"], name);
    }
    assert_eq!(client.delete(&detail).send().await.unwrap().status(), 200);
}
