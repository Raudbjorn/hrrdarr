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
                "baseUrl apiPath apiKey categories animeCategories animeStandardFormatSearch additionalParameters"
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
                "baseUrl apiPath apiKey categories additionalParameters removeYear"
            }
        }
        "FileList" => {
            if tv {
                assert_eq!(field(template, "categories"), &json!([23, 21, 27]));
                "username passkey baseUrl categories animeCategories"
            } else {
                assert_eq!(template["implementationName"], "FileList.io");
                assert_eq!(field(template, "categories"), &json!([1, 4, 19, 6]));
                "username passkey baseUrl categories"
            }
        }
        "HDBits" => "baseUrl username apiKey categories codecs mediums",
        "TorrentRssIndexer" => "baseUrl cookie allowZeroSize",
        "IPTorrents" => "baseUrl",
        "Nyaa" if tv => "baseUrl animeStandardFormatSearch additionalParameters",
        "Nyaa" => "baseUrl additionalParameters",
        "BroadcastheNet" | "Torrentleech" if tv => "baseUrl apiKey",
        "Fanzub" if tv => "baseUrl animeStandardFormatSearch",
        "PassThePopcorn" if !tv => "baseUrl aPIUser aPIKey",
        "TorrentPotato" if !tv => "baseUrl user passkey",
        _ => panic!("unexpected indexer {key}"),
    };
    let mut expected: Vec<_> = prefix.split_whitespace().collect();
    if protocol == "torrent" {
        expected.push("minimumSeeders");
        assert_eq!(field(template, "minimumSeeders"), 1);
        if !tv {
            expected.push("requiredFlags");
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
                "baseUrl" => json!(format!("{base}/private-route")),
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
        assert!(!row.to_string().contains("private-route"), "{key}");
        assert_eq!(response(client, &detail, 200).await, row);
        if row["protocol"] == "torrent" {
            assert_eq!(field(&row, "minimumSeeders"), 2);
        }
        match key {
            "HDBits" => assert_eq!(field(&row, "categories"), &json!([1, 3])),
            "FileList" => assert_eq!(field(&row, "categories"), &json!([24])),
            "Newznab" => assert!(field(&row, "apiPath").is_null()),
            _ => {}
        }
        // Post the masked response back. Every supported non-default filter must survive
        // a native read, including the fields which native serde omits when empty.
        let updates = [
            ("allowZeroSize", "allow_zero_size", json!(true)),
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
            format!("{base}/private-route{suffix}"),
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
