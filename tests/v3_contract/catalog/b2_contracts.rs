//! B2 V3 contract tests for:
//! - api.058/067: Localization (EN + IS switch, TV localization/{id} vs Movie 404)
//! - api.102/110: Custom format exhaustive individual condition specs (8 TV + 10 Movie)
//! - api.103/111: Usenet delay profiles (preferredProtocol=usenet, delays, bypasses, reorder, readback)
//! - api.109/117: TV pack release profiles (unaired packs, airDateRestriction, excludedTags, movie rejection)
use super::*;

#[tokio::test]
async fn localization_serves_english_and_icelandic_and_scopes_detail_route() -> Result<(), Error> {
    let sandbox = Sandbox(std::env::temp_dir().join(format!("v3-loc-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&sandbox.0)?;
    let db = Arc::new(Database::open_local(sandbox.0.join("instance.db")).await?);
    let router = Router::new()
        .merge(hrrdarr::library::router(db.clone()))
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db, MediaDomain::Movies));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", socket.local_addr()?);
    let _server = Listener(tokio::spawn(async move {
        axum::serve(socket, router).await.unwrap()
    }));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .no_proxy()
        .build()?;

    for (app, tv) in [("sonarr", true), ("radarr", false)] {
        let api = format!("{base}/{app}/api/v3");
        let lang = response(&client, &format!("{api}/localization/language"), 200).await;
        assert_eq!(lang, json!({"identifier":"en"}));
        let strings = response(&client, &format!("{api}/localization"), 200).await;
        // File browsing and bulk operations share the native dictionary on both mounts.
        assert_eq!(strings["strings"]["Path"], "Path");
        assert_eq!(strings["strings"]["ApplyTags"], "Apply tags");
        assert_eq!(strings["strings"]["Series"], "Series");
        assert_eq!(strings["strings"]["Movies"], "Movies");
        assert_eq!(strings["strings"]["DownloadClients"], "Download clients");
        // Reasoning: #762 aligns V3 query handling with Sonarr/Radarr by ignoring undeclared
        // parameters (`?lang=is`, `?x=1`) while still rejecting cross-library `media_type`.
        assert_eq!(
            response(&client, &format!("{api}/localization?lang=is"), 200).await,
            strings
        );
        assert_eq!(
            response(&client, &format!("{api}/localization/language?x=1"), 200).await,
            lang
        );
        response(&client, &format!("{api}/localization?media_type=tv"), 400).await;
        response(
            &client,
            &format!("{api}/localization/language?media_type=tv"),
            400,
        )
        .await;
        // TV exposes /localization/{id}; Radarr does not (404).
        if tv {
            assert_eq!(
                response(&client, &format!("{api}/localization/1"), 200).await,
                strings
            );
            response(&client, &format!("{api}/localization/bad"), 400).await;
        } else {
            assert_eq!(
                client
                    .get(format!("{api}/localization/1"))
                    .send()
                    .await?
                    .status(),
                404
            );
        }
    }

    // Switch TV UI language to Icelandic (`is`) via native UI settings; Movie remains English (`en`).
    let mut ui_cfg = response(&client, &format!("{base}/api/v1/config/ui"), 200).await;
    ui_cfg["library"]["tv"]["display"] = json!({
        "language": "is",
        "locale": "is-IS",
        "time_zone": "UTC",
        "date_style": "short",
        "time_style": "twenty_four",
        "theme": "system",
        "columns": ["year", "profile"],
        "unmonitored": true
    });
    write(client.put(format!("{base}/api/v1/config/ui")), ui_cfg, 200).await;
    assert_eq!(
        response(
            &client,
            &format!("{base}/sonarr/api/v3/localization/language"),
            200
        )
        .await,
        json!({"identifier":"is"})
    );
    let is_strings = response(&client, &format!("{base}/sonarr/api/v3/localization"), 200).await;
    assert_eq!(is_strings["strings"]["Path"], "Slóð");
    assert_ne!(is_strings["strings"]["Settings"], "Settings");
    assert_eq!(
        response(
            &client,
            &format!("{base}/radarr/api/v3/localization/language"),
            200
        )
        .await,
        json!({"identifier":"en"})
    );
    Ok(())
}

#[tokio::test]
async fn localization_covers_all_required_languages_and_canonical_keys_for_both_mounts()
-> Result<(), Error> {
    use hrrdarr::localization::{CANONICAL_V3_KEYS, InterfaceLanguage};

    let sandbox =
        Sandbox(std::env::temp_dir().join(format!("v3-loc-all-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&sandbox.0)?;
    let db = Arc::new(Database::open_local(sandbox.0.join("instance.db")).await?);
    let router = Router::new()
        .merge(hrrdarr::library::router(db.clone()))
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db, MediaDomain::Movies));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", socket.local_addr()?);
    let _server = Listener(tokio::spawn(async move {
        axum::serve(socket, router).await.unwrap()
    }));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .no_proxy()
        .build()?;

    let en_strings = response(&client, &format!("{base}/sonarr/api/v3/localization"), 200).await;
    let en_map = en_strings["strings"].as_object().unwrap();
    for &(key, english) in CANONICAL_V3_KEYS {
        assert_eq!(
            en_map.get(key).and_then(Value::as_str),
            Some(english),
            "English canonical key {key}"
        );
    }

    for (app, peer, domain, bad_domain_id) in [
        ("sonarr", "radarr", MediaDomain::Tv, 30),
        ("radarr", "sonarr", MediaDomain::Movies, 33),
    ] {
        let api = format!("{base}/{app}/api/v3");
        let peer_api = format!("{base}/{peer}/api/v3");
        // Reject unsupported and sibling-domain language IDs without altering state.
        for bad_id in [0, -1, 999, bad_domain_id] {
            write(
                client.put(format!("{api}/config/ui/1")),
                json!({"uiLanguage": bad_id}),
                400,
            )
            .await;
        }
        let peer_before =
            response(&client, &format!("{peer_api}/localization/language"), 200).await;

        for &lang in InterfaceLanguage::ALL {
            let lang_id = lang.v3_id(domain).unwrap();
            let saved = write(
                client.put(format!("{api}/config/ui/1")),
                json!({"uiLanguage": lang_id}),
                202,
            )
            .await;
            assert_eq!(saved["uiLanguage"], lang_id, "{app} {}", lang.code());
            assert_eq!(
                response(&client, &format!("{api}/localization/language"), 200).await,
                json!({"identifier": lang.code()}),
                "{app} {}",
                lang.code()
            );
            assert_eq!(
                response(&client, &format!("{peer_api}/localization/language"), 200).await,
                peer_before,
                "changing {app} language must not mutate {peer}"
            );

            let body = response(&client, &format!("{api}/localization"), 200).await;
            assert_eq!(body["id"], 0);
            let strings = body["strings"].as_object().unwrap();
            assert_eq!(strings.len(), en_map.len(), "{app} {}", lang.code());
            for &(key, english) in CANONICAL_V3_KEYS {
                let value = strings
                    .get(key)
                    .and_then(Value::as_str)
                    .unwrap_or_else(|| panic!("{app} {} missing {key}", lang.code()));
                assert!(
                    !value.trim().is_empty(),
                    "{app} {} blank {key}",
                    lang.code()
                );
                if lang == InterfaceLanguage::En {
                    assert_eq!(value, english, "{app} en {key}");
                }
            }
            if lang != InterfaceLanguage::En {
                let (expected_settings, expected_library) = match lang {
                    InterfaceLanguage::Is => ("Stillingar", "Safn"),
                    InterfaceLanguage::Da => ("Indstillinger", "Bibliotek"),
                    InterfaceLanguage::Nb => ("Innstillinger", "Bibliotek"),
                    InterfaceLanguage::Sv => ("Inställningar", "Bibliotek"),
                    InterfaceLanguage::Fi => ("Asetukset", "Kirjasto"),
                    InterfaceLanguage::De => ("Einstellungen", "Bibliothek"),
                    InterfaceLanguage::Es => ("Ajustes", "Biblioteca"),
                    InterfaceLanguage::Fr => ("Paramètres", "Bibliothèque"),
                    InterfaceLanguage::It => ("Impostazioni", "Libreria"),
                    InterfaceLanguage::Nl => ("Instellingen", "Bibliotheek"),
                    InterfaceLanguage::Pl => ("Ustawienia", "Biblioteka"),
                    InterfaceLanguage::PtBr => ("Configurações", "Biblioteca"),
                    InterfaceLanguage::Ja => ("設定", "ライブラリ"),
                    InterfaceLanguage::Ko => ("설정", "라이브러리"),
                    InterfaceLanguage::ZhCn => ("设置", "媒体库"),
                    InterfaceLanguage::En => unreachable!(),
                };
                assert_eq!(
                    strings["Settings"],
                    expected_settings,
                    "{app} {}",
                    lang.code()
                );
                assert_eq!(
                    strings["Library"],
                    expected_library,
                    "{app} {}",
                    lang.code()
                );
                assert_ne!(strings["Save"], "Save", "{app} {}", lang.code());
                assert_ne!(strings["Calendar"], "Calendar", "{app} {}", lang.code());
            }
            if domain == MediaDomain::Tv {
                assert_eq!(
                    response(&client, &format!("{api}/localization/1"), 200).await,
                    body
                );
            } else {
                assert_eq!(
                    client
                        .get(format!("{api}/localization/1"))
                        .send()
                        .await?
                        .status(),
                    404
                );
            }
        }
        // Reset back to English before checking the sibling mount.
        write(
            client.put(format!("{api}/config/ui/1")),
            json!({"uiLanguage": 1}),
            202,
        )
        .await;
    }

    // Verify an untranslated derived key absent from de.json translates in Icelandic and
    // falls back to its exact English label in German on both /sonarr and /radarr.
    let de_pack: std::collections::BTreeMap<String, String> =
        serde_json::from_str(include_str!("../../../frontend/src/lib/locales/de.json")).unwrap();
    let (fallback_key, fallback_en) = en_map
        .iter()
        .find_map(|(k, v)| {
            let label = v.as_str()?;
            (!de_pack.contains_key(label)).then_some((k.clone(), label.to_owned()))
        })
        .expect("expected a derived V3 key absent from de.json");
    for (app, domain) in [("sonarr", MediaDomain::Tv), ("radarr", MediaDomain::Movies)] {
        let api = format!("{base}/{app}/api/v3");
        write(
            client.put(format!("{api}/config/ui/1")),
            json!({"uiLanguage": InterfaceLanguage::Is.v3_id(domain).unwrap()}),
            202,
        )
        .await;
        let is_body = response(&client, &format!("{api}/localization"), 200).await;
        assert_ne!(
            is_body["strings"][&fallback_key],
            fallback_en.as_str(),
            "{app}: expected Icelandic translation for {fallback_key}"
        );
        write(
            client.put(format!("{api}/config/ui/1")),
            json!({"uiLanguage": InterfaceLanguage::De.v3_id(domain).unwrap()}),
            202,
        )
        .await;
        let de_body = response(&client, &format!("{api}/localization"), 200).await;
        let de_map = de_body["strings"].as_object().unwrap();
        assert_eq!(de_map["Settings"], "Einstellungen");
        assert_eq!(de_map["DownloadClients"], "Download-Clients");
        assert_eq!(
            de_map.get(&fallback_key).and_then(Value::as_str),
            Some(fallback_en.as_str()),
            "{app}: expected English fallback for untranslated key {fallback_key}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn custom_format_exhaustive_individual_conditions_round_trip() -> Result<(), Error> {
    let sandbox = Sandbox(std::env::temp_dir().join(format!("v3-cf-all-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&sandbox.0)?;
    let db = Arc::new(Database::open_local(sandbox.0.join("instance.db")).await?);
    let router = Router::new()
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db, MediaDomain::Movies));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", socket.local_addr()?);
    let _server = Listener(tokio::spawn(async move {
        axum::serve(socket, router).await.unwrap()
    }));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .no_proxy()
        .build()?;

    let tv_specs: Vec<(&str, Value)> = vec![
        (
            "ReleaseTitleSpecification",
            json!([{"name":"value","value":"(?i)REMUX"}]),
        ),
        (
            "LanguageSpecification",
            json!([{"name":"value","value":1},{"name":"exceptLanguage","value":false}]),
        ),
        (
            "IndexerFlagSpecification",
            json!([{"name":"value","value":1}]),
        ),
        ("SourceSpecification", json!([{"name":"value","value":3}])),
        (
            "ResolutionSpecification",
            json!([{"name":"value","value":1080}]),
        ),
        (
            "SizeSpecification",
            json!([{"name":"min","value":1.5},{"name":"max","value":25.0}]),
        ),
        (
            "ReleaseGroupSpecification",
            json!([{"name":"value","value":"^NTb$"}]),
        ),
        (
            "ReleaseTypeSpecification",
            json!([{"name":"value","value":2}]),
        ),
    ];
    let mv_specs: Vec<(&str, Value)> = vec![
        (
            "ReleaseTitleSpecification",
            json!([{"name":"value","value":"(?i)IMAX"}]),
        ),
        (
            "LanguageSpecification",
            json!([{"name":"value","value":1},{"name":"exceptLanguage","value":true}]),
        ),
        (
            "IndexerFlagSpecification",
            json!([{"name":"value","value":1}]),
        ),
        ("SourceSpecification", json!([{"name":"value","value":7}])),
        (
            "ResolutionSpecification",
            json!([{"name":"value","value":2160}]),
        ),
        (
            "SizeSpecification",
            json!([{"name":"min","value":2.0},{"name":"max","value":60.0}]),
        ),
        (
            "ReleaseGroupSpecification",
            json!([{"name":"value","value":"^FraMeSToR$"}]),
        ),
        (
            "EditionSpecification",
            json!([{"name":"value","value":"(?i)Director.?s Cut"}]),
        ),
        (
            "QualityModifierSpecification",
            json!([{"name":"value","value":5}]),
        ),
        (
            "YearSpecification",
            json!([{"name":"min","value":2010},{"name":"max","value":2026}]),
        ),
    ];

    for (app, foreign_app, specs) in [
        ("sonarr", "radarr", &tv_specs),
        ("radarr", "sonarr", &mv_specs),
    ] {
        let cf = format!("{base}/{app}/api/v3/customformat");
        let foreign_cf = format!("{base}/{foreign_app}/api/v3/customformat");
        for (idx, (impl_name, fields)) in specs.iter().enumerate() {
            let body = json!({
                "name": format!("CF-{idx}-{impl_name}"),
                "includeCustomFormatWhenRenaming": idx % 2 == 0,
                "specifications": [{
                    "name": format!("Cond-{impl_name}"),
                    "implementation": impl_name,
                    "negate": idx % 3 == 0,
                    "required": true,
                    "fields": fields
                }]
            });
            let created = write(client.post(&cf), body, 201).await;
            let id = created["id"].as_i64().unwrap();
            assert_eq!(created["specifications"][0]["implementation"], *impl_name);
            let read = response(&client, &format!("{cf}/{id}"), 200).await;
            assert_eq!(read, created);
            assert_eq!(
                client.delete(format!("{cf}/{id}")).send().await?.status(),
                200
            );
        }
        // Foreign domain-exclusive spec must be rejected with 400.
        let foreign_spec = if app == "sonarr" {
            json!({"name":"Bad","implementation":"EditionSpecification","negate":false,"required":true,"fields":[{"name":"value","value":"Extended"}]})
        } else {
            json!({"name":"Bad","implementation":"ReleaseTypeSpecification","negate":false,"required":true,"fields":[{"name":"value","value":2}]})
        };
        write(
            client.post(&cf),
            json!({"name":"WrongDomain","specifications":[foreign_spec]}),
            400,
        )
        .await;
        // Also ensure foreign mount stays empty.
        assert_eq!(response(&client, &foreign_cf, 200).await, json!([]));
    }
    Ok(())
}

#[tokio::test]
async fn usenet_delay_profiles_and_pack_release_profiles_contract() -> Result<(), Error> {
    let sandbox =
        Sandbox(std::env::temp_dir().join(format!("v3-delay-rel-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&sandbox.0)?;
    let db = Arc::new(Database::open_local(sandbox.0.join("instance.db")).await?);
    let c = db.connect().await?;
    c.execute_batch(
        "INSERT INTO tags(id,media_type,label) VALUES
          (1,'tv','usenet-tv'),(2,'tv','no-packs'),(3,'movies','usenet-mv'),(4,'movies','extra-mv');",
    )
    .await?;
    let router = Router::new()
        .merge(hrrdarr::delay_profiles::router(db.clone()))
        .merge(hrrdarr::release_profiles::router(db.clone()))
        .nest("/sonarr", v3::router(db.clone(), MediaDomain::Tv))
        .nest("/radarr", v3::router(db.clone(), MediaDomain::Movies));
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", socket.local_addr()?);
    let _server = Listener(tokio::spawn(async move {
        axum::serve(socket, router).await.unwrap()
    }));
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .no_proxy()
        .build()?;

    // --- Usenet Delay Profiles (api.103/111) ---
    for (app, media, tag_a, tag_b) in [("sonarr", "tv", 1, 2), ("radarr", "movies", 3, 4)] {
        let dp = format!("{base}/{app}/api/v3/delayprofile");
        let existing = response(&client, &dp, 200).await;
        let global_id = existing[0]["id"].as_i64().unwrap();
        // Global profile cannot be deleted (400/409).
        assert!(
            client
                .delete(format!("{dp}/{global_id}"))
                .send()
                .await?
                .status()
                .is_client_error()
        );

        let first = write(
            client.post(&dp),
            json!({
                "enableUsenet": true,
                "enableTorrent": true,
                "preferredProtocol": "usenet",
                "usenetDelay": 120,
                "torrentDelay": 45,
                "bypassIfHighestQuality": true,
                "bypassIfAboveCustomFormatScore": true,
                "minimumCustomFormatScore": 150,
                "tags": [tag_a]
            }),
            201,
        )
        .await;
        assert_eq!(first["preferredProtocol"], "usenet");
        assert_eq!(first["usenetDelay"], 120);
        assert_eq!(first["torrentDelay"], 45);
        assert_eq!(first["bypassIfAboveCustomFormatScore"], true);
        assert_eq!(first["minimumCustomFormatScore"], 150);

        let second = write(
            client.post(&dp),
            json!({
                "enableUsenet": true,
                "enableTorrent": false,
                "preferredProtocol": "usenet",
                "usenetDelay": 60,
                "torrentDelay": 0,
                "bypassIfHighestQuality": false,
                "bypassIfAboveCustomFormatScore": false,
                "minimumCustomFormatScore": 0,
                "tags": [tag_b]
            }),
            201,
        )
        .await;
        let id1 = first["id"].as_i64().unwrap();
        let id2 = second["id"].as_i64().unwrap();

        // Reorder second before first (omitting `after` places at index 0), then back after first.
        let reordered = write(client.put(format!("{dp}/reorder/{id2}")), json!({}), 200).await;
        let ordered_ids: Vec<i64> = reordered
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["id"].as_i64().unwrap())
            .collect();
        assert_eq!(ordered_ids[0], id2);
        assert_eq!(ordered_ids[1], id1);
        let restored = write(
            client.put(format!("{dp}/reorder/{id2}?after={id1}")),
            json!({}),
            200,
        )
        .await;
        let restored_ids: Vec<i64> = restored
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["id"].as_i64().unwrap())
            .collect();
        assert_eq!(restored_ids[0], id1);
        assert_eq!(restored_ids[1], id2);

        // Verify native API readback matches Usenet policy.
        let native = response(
            &client,
            &format!("{base}/api/v1/{media}/delay-profiles"),
            200,
        )
        .await;
        let native_first = native["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == id1)
            .unwrap();
        assert_eq!(native_first["settings"]["preferred_protocol"], "usenet");
        assert_eq!(native_first["settings"]["usenet_delay_minutes"], 120);

        assert_eq!(
            client.delete(format!("{dp}/{id1}")).send().await?.status(),
            200
        );
        assert_eq!(
            client.delete(format!("{dp}/{id2}")).send().await?.status(),
            200
        );
    }

    // --- Pack Release Profiles (api.109/117) ---
    let tv_rp = format!("{base}/sonarr/api/v3/releaseprofile");
    let mv_rp = format!("{base}/radarr/api/v3/releaseprofile");

    let created_tv = write(
        client.post(&tv_rp),
        json!({
            "name": "Season Packs Policy",
            "enabled": true,
            "required": ["WEB-DL", "1080p"],
            "ignored": ["CAM", "TS"],
            "tags": [1],
            "excludedTags": [2],
            "indexerId": 0,
            "airDateRestriction": true,
            "airDateGracePeriod": 7,
            "allowSeasonPackWithoutAllEpisodesAired": true
        }),
        201,
    )
    .await;
    assert_eq!(created_tv["allowSeasonPackWithoutAllEpisodesAired"], true);
    assert_eq!(created_tv["airDateRestriction"], true);
    assert_eq!(created_tv["airDateGracePeriod"], 7);
    assert_eq!(created_tv["excludedTags"], json!([2]));
    let tv_rp_id = created_tv["id"].as_i64().unwrap();

    // Update pack policy fields & verify native TV release-profiles readback.
    let mut updated_tv = created_tv.clone();
    updated_tv["allowSeasonPackWithoutAllEpisodesAired"] = json!(false);
    updated_tv["airDateGracePeriod"] = json!(14);
    let saved_tv = write(client.put(format!("{tv_rp}/{tv_rp_id}")), updated_tv, 202).await;
    assert_eq!(saved_tv["allowSeasonPackWithoutAllEpisodesAired"], false);
    assert_eq!(saved_tv["airDateGracePeriod"], 14);
    let native_tv_rp = response(&client, &format!("{base}/api/v1/tv/release-profiles"), 200).await;
    assert_eq!(
        native_tv_rp["profiles"][0]["allow_season_pack_without_all_episodes_aired"],
        false
    );
    assert_eq!(
        native_tv_rp["profiles"][0]["air_date_grace_period_days"],
        14
    );

    // Radarr accepts movie release profile and rejects TV-only pack fields with 400.
    write(
        client.post(&mv_rp),
        json!({
            "name": "Wrong Pack Field",
            "enabled": true,
            "required": ["Bluray"],
            "ignored": [],
            "tags": [3],
            "indexerId": 0,
            "allowSeasonPackWithoutAllEpisodesAired": true
        }),
        400,
    )
    .await;
    let created_mv = write(
        client.post(&mv_rp),
        json!({
            "name": "Movie Policy",
            "enabled": true,
            "required": ["Bluray"],
            "ignored": ["CAM"],
            "tags": [3],
            "indexerId": 0
        }),
        201,
    )
    .await;
    let mv_rp_id = created_mv["id"].as_i64().unwrap();
    assert!(
        created_mv
            .get("allowSeasonPackWithoutAllEpisodesAired")
            .is_none()
    );
    assert_eq!(
        client
            .delete(format!("{tv_rp}/{tv_rp_id}"))
            .send()
            .await?
            .status(),
        200
    );
    assert_eq!(
        client
            .delete(format!("{mv_rp}/{mv_rp_id}"))
            .send()
            .await?
            .status(),
        200
    );
    Ok(())
}
