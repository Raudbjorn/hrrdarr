use hrrdarr::{
    api::MediaDomain,
    db::Database,
    providers::indexer,
    search::{self, Disposition, ReleaseTarget, SearchContext},
};
use std::sync::Arc;
// Release-term evaluation admits two process-wide operations with no wait queue and sheds the
// rest as retryable `release_term_busy`. That is intended load shedding, but libtest runs these
// tests on parallel threads in one process, so serialize them instead of tripping it.
static TERM_ADMISSION: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
struct Scratch(std::path::PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}
fn release(title: &str, tv: bool) -> indexer::Release {
    let category = if tv { 5030 } else { 2030 };
    let xml = format!(
        r#"<rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel><item><title>{title}</title><guid>release-guid</guid><pubDate>Thu, 24 Sep 2026 12:00:00 +0000</pubDate><link>https://example.invalid/private</link><torznab:attr name="category" value="{category}"/><torznab:attr name="size" value="1073741824"/></item></channel></rss>"#
    );
    indexer::parse_page(
        &xml,
        0,
        100,
        true,
        if tv {
            MediaDomain::Tv
        } else {
            MediaDomain::Movies
        },
    )
    .unwrap()
    .items
    .remove(0)
}
#[tokio::test]
async fn tv_language_conditions_assume_series_language_only_for_untagged_releases() {
    let _serial = TERM_ADMISSION.lock().await;
    let scratch =
        Scratch(std::env::temp_dir().join(format!("hrrdarr-tv-lang-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Database::open_local(scratch.0.join("test.db"))
        .await
        .unwrap();
    let c = db.connect().await.unwrap();
    let provider = fixture_indexer(&c).await;
    c.execute_batch(
        r#"INSERT INTO series(id,title,path) VALUES(1,'Harbor','/synthetic/tv');
        INSERT INTO seasons(series_id,number) VALUES(1,1);
        INSERT INTO episodes(id,series_id,season,number,title,runtime) VALUES(1,1,1,1,'Pilot',45);
        INSERT INTO quality_profiles VALUES(1,'tv','HD');
        INSERT INTO quality_profile_items(profile_id,media_type,quality_id,position,allowed) VALUES(1,'tv',3,0,1);
        INSERT INTO quality_profile_policies(profile_id,media_type,upgrade_allowed,cutoff_quality_id,min_format_score,cutoff_format_score,min_upgrade_format_score,language_id) VALUES(1,'tv',1,3,0,0,1,NULL);
        INSERT INTO library_settings(media_type,series_id,quality_profile_id,series_type,use_scene_numbering) VALUES('tv',1,1,'standard',0);
        INSERT INTO custom_formats(id,media_type,name,include_when_renaming,specifications_json) VALUES
        (1,'tv','French',0,'[{"name":"French","required":false,"negate":false,"condition":{"kind":"language","value":2,"except_language":false}}]'),
        (2,'tv','Not English',0,'[{"name":"Not English","required":false,"negate":true,"condition":{"kind":"language","value":1,"except_language":false}}]');
        INSERT INTO quality_profile_format_scores VALUES(1,1,'tv',10),(1,2,'tv',-1);"#,
    )
    .await
    .unwrap();
    for (original, suffix, languages, expected) in [
        (Some(2), "", None, 9),
        (Some(2), ".English", None, 0),
        (Some(2), "", Some("English"), 0),
        (Some(2), "", Some("English,French"), 10),
        (Some(2), "", Some("Unknown"), -1),
        (None, "", None, 0),
        (Some(0), "", None, 0),
    ] {
        c.execute("UPDATE series SET original_language=?", [original])
            .await
            .unwrap();
        let mut item = release(&format!("Harbor.S01E01.1080p.WEB-DL{suffix}"), true);
        item.metadata.languages = languages.into_iter().map(str::to_owned).collect();
        for context in [SearchContext::UserSearch, SearchContext::Rss] {
            let decision =
                search::evaluate(&c, MediaDomain::Tv, provider, &item, context, 1790253000)
                    .await
                    .unwrap();
            assert_eq!(decision.custom_formats.unwrap().score, expected);
        }
    }
}

#[tokio::test]
async fn edition_phrase_in_movie_title_prefers_the_longest_matching_identity() {
    let _serial = TERM_ADMISSION.lock().await;
    let scratch =
        Scratch(std::env::temp_dir().join(format!("hrrdarr-title-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Database::open_local(scratch.0.join("test.db"))
        .await
        .unwrap();
    let c = db.connect().await.unwrap();
    let provider = fixture_indexer(&c).await;
    c.execute_batch(
        "INSERT INTO movie_metadata(id,tmdb_id,title,year,runtime)
      VALUES(1,201,'The Final Cut',2004,100);
      INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'/synthetic/final');",
    )
    .await
    .unwrap();
    let decide = async |name: &str| {
        search::evaluate(
            &c,
            MediaDomain::Movies,
            provider,
            &release(name, false),
            SearchContext::UserSearch,
            1790253000,
        )
        .await
        .unwrap()
    };
    let name = "The.Final.Cut.2004.1080p.WEB-DL";
    let result = decide(name).await;
    assert_eq!(
        result.target,
        Some(ReleaseTarget::Movies { movie_id: 1 }),
        "{:?}",
        result.reasons
    );
    let parsed = result.parsed.unwrap();
    assert_eq!(parsed.title, "The Final Cut");
    assert_eq!(parsed.edition, None);
    // A shorter title can also match by treating the suffix as an edition.
    // Prefer the complete identity, including when it is a catalogue alias.
    c.execute_batch(
        "UPDATE movie_metadata SET title='Cutter' WHERE id=1;
      INSERT INTO movie_alternative_titles(metadata_id,title) VALUES(1,'The Final Cut');
      INSERT INTO movie_metadata(id,tmdb_id,title,year,runtime) VALUES(2,202,'The',2004,100);
      INSERT INTO movies(id,metadata_id,path) VALUES(2,2,'/synthetic/short');",
    )
    .await
    .unwrap();
    for (release, edition) in [
        (name, None),
        ("The.Final.Cut.Extended.2004.1080p.WEB-DL", Some("Extended")),
        (
            "The.Final.Cut.25th.Anniversary.Edition.2004.1080p.WEB-DL",
            Some("25th Anniversary Edition"),
        ),
        (
            "The.Final.Cut.Ultimate.Edition.2004.Uncensored.1080p.WEB-DL",
            Some("Ultimate Edition Uncensored"),
        ),
        (
            "The.Final.Cut.2004.Directors.Cut.1080p.WEB-DL",
            Some("Directors Cut"),
        ),
    ] {
        let result = decide(release).await;
        assert_eq!(
            result.target,
            Some(ReleaseTarget::Movies { movie_id: 1 }),
            "{release}"
        );
        let parsed = result.parsed.unwrap();
        assert_eq!(parsed.title, "The Final Cut");
        assert_eq!(parsed.edition.as_deref(), edition);
    }
    // Explicit IDs still select the shorter movie when Final Cut is an actual edition.
    let mut identified = release(name, false);
    identified.facts.identifiers = indexer::ReleaseIdentifiers::Movie {
        tmdb_id: Some(202),
        imdb_id: None,
    };
    let result = search::evaluate(
        &c,
        MediaDomain::Movies,
        provider,
        &identified,
        SearchContext::UserSearch,
        1790253000,
    )
    .await
    .unwrap();
    assert_eq!(result.target, Some(ReleaseTarget::Movies { movie_id: 2 }));
    assert_eq!(result.parsed.unwrap().edition.as_deref(), Some("Final Cut"));
    // Equal identities still require disambiguation rather than a first-row win.
    c.execute(
        "INSERT INTO movie_alternative_titles(metadata_id,title) VALUES(2,'The Final Cut')",
        (),
    )
    .await
    .unwrap();
    assert_eq!(decide(name).await.reasons, ["ambiguous_library_match"]);
}

#[tokio::test]
async fn movie_remakes_require_consistent_ids_and_years_in_both_search_contexts() {
    let _serial = TERM_ADMISSION.lock().await;
    let scratch =
        Scratch(std::env::temp_dir().join(format!("hrrdarr-remakes-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Database::open_local(scratch.0.join("test.db"))
        .await
        .unwrap();
    let c = db.connect().await.unwrap();
    let provider = fixture_indexer(&c).await;
    c.execute_batch(
        "INSERT INTO movie_metadata(id,tmdb_id,imdb_id,title,year,secondary_year,runtime)
            VALUES(1,201,'tt1000001','Harbor',1980,1981,100),(2,202,'tt1000002','Harbor',2020,NULL,100);
         INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'/original'),(2,2,'/remake');
         INSERT INTO movie_alternative_titles(metadata_id,title) VALUES(1,'Le Port'),(2,'Le Port');
         INSERT INTO quality_profiles VALUES(1,'movies','Web');
         INSERT INTO quality_profile_items(profile_id,media_type,quality_id,position,allowed) VALUES(1,'movies',3,0,1);
         INSERT INTO quality_profile_policies(profile_id,media_type,upgrade_allowed,cutoff_quality_id,min_format_score,cutoff_format_score,min_upgrade_format_score,language_id)
            VALUES(1,'movies',1,3,0,0,1,-1);
         INSERT INTO library_settings(media_type,movie_id,quality_profile_id,minimum_availability)
            VALUES('movies',1,1,'released'),('movies',2,1,'released');
         INSERT INTO release_delay_policies VALUES('movies',60,60,0);"
    ).await.unwrap();
    for (year, tmdb_id, imdb, owner) in [
        (1980, None, None, Some(1)),
        (1981, None, Some("tt1000001"), Some(1)),
        (2020, None, None, Some(2)),
        (2020, Some(202), Some("tt1000002"), Some(2)),
        (2020, Some(202), Some("tt1000001"), None),
        (1980, Some(202), None, None),
        (2020, None, Some("tt1000001"), None),
    ] {
        let mut item = release(&format!("Le.Port.{year}.1080p.WEB-DL"), false);
        item.facts.identifiers = indexer::ReleaseIdentifiers::Movie {
            tmdb_id,
            imdb_id: imdb.map(str::to_string),
        };
        for context in [SearchContext::Rss, SearchContext::UserSearch] {
            let decision = search::evaluate(
                &c,
                MediaDomain::Movies,
                provider,
                &item,
                context,
                1790253000,
            )
            .await
            .unwrap();
            assert_eq!(
                decision.target,
                owner.map(|movie_id| ReleaseTarget::Movies { movie_id }),
                "{year} {tmdb_id:?} {imdb:?} {context:?}"
            );
            match owner {
                None => assert_eq!(decision.reasons, ["no_library_match"]),
                Some(_) if context == SearchContext::Rss => {
                    assert!(decision.reasons.iter().any(|r| r == "movie_unavailable"))
                }
                Some(_) => assert_eq!(
                    decision.disposition,
                    Disposition::Accept,
                    "{:?}",
                    decision.reasons
                ),
            }
        }
    }
    // User search may skip the date gate but the same movie still requires an allowed quality.
    let denied = search::evaluate(
        &c,
        MediaDomain::Movies,
        provider,
        &release("Le.Port.2020.1080p.Bluray", false),
        SearchContext::UserSearch,
        1790253000,
    )
    .await
    .unwrap();
    assert_eq!(denied.reasons, ["quality_not_allowed"]);
}

#[tokio::test]
async fn both_domain_decisions_and_real_search_consumer() {
    let _serial = TERM_ADMISSION.lock().await;
    let path = std::env::temp_dir().join(format!("hrrdarr-release-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&path).unwrap();
    let _scratch = Scratch(path.clone());
    let db = Arc::new(Database::open_local(path.join("test.db")).await.unwrap());
    let c = db.connect().await.unwrap();
    let fixture_indexer_id = fixture_indexer(&c).await;
    // Any (-1) keeps this fixture language-unrestricted; Original (-2) requires audio matching.
    c.execute_batch("INSERT INTO series(id,tvdb_id,title,path) VALUES(1,101,'Harbor','/synthetic/tv'); INSERT INTO seasons(series_id,number) VALUES(1,1); INSERT INTO episodes(id,series_id,season,number,title,runtime) VALUES(1,1,1,1,'Pilot',45),(2,1,1,2,'Second',45); UPDATE episodes SET air_date_utc='2026-09-23 12:00:00'; INSERT INTO movie_metadata(id,tmdb_id,title,year,runtime,digital_release) VALUES(1,201,'Harbor',2026,100,'2026-09-25 12:00:00'); INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'/synthetic/movie'); INSERT INTO movie_alternative_titles(metadata_id,title) VALUES(1,'Safe Harbor'); INSERT INTO quality_profiles VALUES(1,'tv','HD'),(2,'movies','HD'); INSERT INTO quality_profile_items(profile_id,media_type,quality_id,position,allowed) VALUES(1,'tv',5,0,1),(1,'tv',3,1,1),(2,'movies',5,0,1),(2,'movies',3,1,1); INSERT INTO quality_profile_policies(profile_id,media_type,upgrade_allowed,cutoff_quality_id,min_format_score,cutoff_format_score,min_upgrade_format_score,language_id) VALUES(1,'tv',1,3,0,0,1,NULL),(2,'movies',1,3,0,0,1,-1); INSERT INTO library_settings(media_type,series_id,quality_profile_id,series_type,use_scene_numbering) VALUES('tv',1,1,'standard',0); INSERT INTO library_settings(media_type,movie_id,quality_profile_id,minimum_availability) VALUES('movies',1,2,'released'); INSERT INTO release_delay_policies VALUES('tv',60,60,0),('movies',60,60,0);").await.unwrap();
    // Feed requests are shared. Block unrelated titles once RSS identifies their owners.
    c.execute_batch("INSERT INTO tags(id,media_type,label) VALUES(91,'tv','private-tv'),(92,'movies','private-film');
        INSERT INTO provider_scope_tags SELECT p.id,t.media_type,t.id FROM providers p CROSS JOIN tags t;").await.unwrap();
    for (media, title) in [
        (MediaDomain::Tv, "Harbor.S01E01.1080p.WEB-DL"),
        (MediaDomain::Movies, "Harbor.2026.1080p.WEB-DL"),
    ] {
        let denied = search::evaluate(
            &c,
            media,
            fixture_indexer_id,
            &release(title, media == MediaDomain::Tv),
            SearchContext::Rss,
            1790253000,
        )
        .await
        .unwrap();
        assert!(
            denied.reasons.iter().any(|reason| reason == "tag_mismatch"),
            "{:?}",
            denied.reasons
        );
    }
    c.execute_batch("DELETE FROM provider_scope_tags; DELETE FROM tags WHERE id IN (91,92);")
        .await
        .unwrap();
    // Compare complete release membership with scored custom-format inputs, then
    // restore the baseline policy used by the remaining availability assertions.
    c.execute_batch(r#"INSERT INTO custom_formats(id,media_type,name,include_when_renaming,specifications_json) VALUES
        (1,'tv','Range',0,'[{"name":"Multi","required":false,"negate":false,"condition":{"kind":"release_type","value":2}}]'),
        (2,'tv','Season',0,'[{"name":"Pack","required":false,"negate":false,"condition":{"kind":"release_type","value":3}}]'),
        (3,'movies','Alternate cut',0,'[{"name":"Cut","required":false,"negate":false,"condition":{"kind":"edition","pattern":"Directors Cut"}}]');
        INSERT INTO quality_profile_format_scores VALUES(1,1,'tv',10),(1,2,'tv',20),(2,3,'movies',30);
        UPDATE movie_metadata SET secondary_year=2025;
        "#).await.unwrap();
    for (title, score) in [
        ("Harbor.S01E01-E02.1080p.WEB-DL", 10),
        ("Harbor.1x01-02.1080p.WEB-DL", 10),
        ("Harbor.Season.1.Complete.1080p.WEB-DL", 20),
    ] {
        let decision = search::evaluate(
            &c,
            MediaDomain::Tv,
            fixture_indexer_id,
            &release(title, true),
            SearchContext::UserSearch,
            1790253000,
        )
        .await
        .unwrap();
        assert_eq!(
            decision.target,
            Some(ReleaseTarget::Tv {
                series_id: 1,
                episode_ids: vec![1, 2]
            }),
            "{title}"
        );
        assert_eq!(decision.custom_formats.unwrap().score, score);
    }
    let missing = search::evaluate(
        &c,
        MediaDomain::Tv,
        fixture_indexer_id,
        &release("Harbor.S01E01-E03.1080p.WEB-DL", true),
        SearchContext::UserSearch,
        1790253000,
    )
    .await
    .unwrap();
    assert_eq!(missing.reasons, ["no_library_match"]);
    let cut = release("Safe.Harbor.Directors.Cut.2025.1080p.WEB-DL", false);
    let decision = search::evaluate(
        &c,
        MediaDomain::Movies,
        fixture_indexer_id,
        &cut,
        SearchContext::UserSearch,
        1790253000,
    )
    .await
    .unwrap();
    assert_eq!(decision.target, Some(ReleaseTarget::Movies { movie_id: 1 }));
    assert_eq!(decision.custom_formats.unwrap().score, 30);
    // Movie indexer flags are alternatives, not an all-of mask. Explicit search
    // bypasses availability but not the configured flags or known low seeder count.
    c.execute("INSERT INTO indexer_release_options(provider_id,media_type,implementation,required_flags,minimum_seeders) VALUES(?,'movies','torznab','[1,128]',3)",[fixture_indexer_id.to_string()]).await.unwrap();
    for (free, scene, seeders, denied) in [
        (false, false, Some(3), Some("required_indexer_flags")),
        (true, false, Some(2), Some("not_enough_seeders")),
        (true, false, Some(3), None),
        (false, true, None, None),
    ] {
        let mut item = release("Safe.Harbor.Directors.Cut.2025.1080p.WEB-DL", false);
        item.facts.torrent.as_mut().unwrap().download_volume_factor = free.then_some(0.0);
        item.facts.scene = Some(scene);
        item.metadata.seeders = seeders;
        for context in [SearchContext::Rss, SearchContext::UserSearch] {
            let d = search::evaluate(
                &c,
                MediaDomain::Movies,
                fixture_indexer_id,
                &item,
                context,
                1790253000,
            )
            .await
            .unwrap();
            for reason in ["required_indexer_flags", "not_enough_seeders"] {
                assert_eq!(
                    d.reasons.iter().any(|r| r == reason),
                    denied == Some(reason),
                    "{:?}",
                    d.reasons
                );
            }
            if context == SearchContext::UserSearch && denied.is_none() {
                assert_eq!(d.disposition, Disposition::Accept, "{:?}", d.reasons);
            }
        }
    }
    c.execute(
        "DELETE FROM indexer_release_options WHERE provider_id=?",
        [fixture_indexer_id.to_string()],
    )
    .await
    .unwrap();
    // Unknown size/runtime cannot establish a per-minute violation. Disk capacity
    // still applies independently when the indexer knows the byte count.
    c.execute(
        "UPDATE movies SET path=? WHERE id=1",
        [path.to_str().unwrap()],
    )
    .await
    .unwrap();
    c.execute_batch(
        "UPDATE quality_definitions SET min_size=1 WHERE media_type='movies' AND quality_id=3",
    )
    .await
    .unwrap();
    for (runtime, size, expected) in [
        (Some(100), None, None),
        (Some(100), Some(0), None),
        (Some(100), Some(1), Some("size_outside_profile")),
        (None, Some(1), None),
        (None, Some(i64::MAX as u64), Some("minimum_free_space")),
    ] {
        c.execute("UPDATE movie_metadata SET runtime=? WHERE id=1", [runtime])
            .await
            .unwrap();
        let mut item = release("Harbor.2026.1080p.WEB-DL", false);
        item.metadata.size_bytes = size;
        let d = search::evaluate(
            &c,
            MediaDomain::Movies,
            fixture_indexer_id,
            &item,
            SearchContext::UserSearch,
            1790253000,
        )
        .await
        .unwrap();
        assert_eq!(
            d.reasons,
            expected.into_iter().collect::<Vec<_>>(),
            "{runtime:?} {size:?}"
        );
    }
    c.execute_batch("UPDATE movies SET path='/synthetic/movie'; UPDATE movie_metadata SET runtime=100; UPDATE quality_definitions SET min_size=NULL WHERE media_type='movies' AND quality_id=3").await.unwrap();
    // The global size ceiling applies to both protocols. Age and retention
    // constrain Usenet only and use minutes and completed days, respectively.
    c.execute_batch("UPDATE indexer_options SET maximum_size_mib=1024, minimum_age_minutes=10, retention_days=3 WHERE media_type='movies'").await.unwrap();
    let published = 1790251200;
    for (torrent, age, size, rejection) in [
        (true, 1, 1024, None),
        (false, 599, 1024, Some("release_too_new")),
        (false, 600, 1024, None),
        (false, 4 * 86400 - 1, 1024, None),
        (false, 4 * 86400, 1024, Some("release_beyond_retention")),
        (true, 4 * 86400, 1025, Some("release_above_maximum_size")),
    ] {
        let mut item = release("Safe.Harbor.Directors.Cut.2025.1080p.WEB-DL", false);
        if !torrent {
            item.facts.torrent = None;
        }
        item.metadata.size_bytes = Some(size * 1024 * 1024);
        let d = search::evaluate(
            &c,
            MediaDomain::Movies,
            fixture_indexer_id,
            &item,
            SearchContext::UserSearch,
            published + age,
        )
        .await
        .unwrap();
        assert_eq!(
            d.reasons,
            rejection.into_iter().collect::<Vec<_>>(),
            "age {age} torrent {torrent}"
        );
    }
    c.execute_batch("UPDATE indexer_options SET maximum_size_mib=0, minimum_age_minutes=0, retention_days=0 WHERE media_type='movies'").await.unwrap();
    for (marker, denied) in [
        ("KORSUB", true),
        ("HC", true),
        ("SUBBED", true),
        ("SoftSubs", false),
        ("MultiSubs", false),
        ("HorribleSubs", false),
    ] {
        let item = release(&format!("Safe.Harbor.2025.1080p.WEB-DL.{marker}"), false);
        let d = search::evaluate(
            &c,
            MediaDomain::Movies,
            fixture_indexer_id,
            &item,
            SearchContext::UserSearch,
            1790253000,
        )
        .await
        .unwrap();
        assert_eq!(
            d.reasons.iter().any(|r| r == "hardcoded_subtitles"),
            denied,
            "{marker}: {:?}",
            d.reasons
        );
    }
    c.execute("UPDATE indexer_options SET whitelisted_hardcoded_subs='eng, kor' WHERE media_type='movies'",()).await.unwrap();
    let item = release("Safe.Harbor.2025.1080p.WEB-DL.KORSUB", false);
    assert_eq!(
        search::evaluate(
            &c,
            MediaDomain::Movies,
            fixture_indexer_id,
            &item,
            SearchContext::UserSearch,
            1790253000
        )
        .await
        .unwrap()
        .disposition,
        Disposition::Accept
    );
    let pending = search::evaluate(
        &c,
        MediaDomain::Movies,
        fixture_indexer_id,
        &cut,
        SearchContext::Rss,
        1790253000,
    )
    .await
    .unwrap();
    assert!(
        pending.reasons.contains(&"movie_unavailable".to_string()),
        "{:?}",
        pending.reasons
    );
    c.execute_batch("DELETE FROM quality_profile_format_scores; DELETE FROM custom_formats; UPDATE movie_metadata SET secondary_year=NULL;").await.unwrap();
    let now = chrono::DateTime::parse_from_rfc3339("2026-09-24T12:30:00Z")
        .unwrap()
        .timestamp();
    let tv = release("Harbor.S01E01.1080p.WEB-DL", true);
    let movie = release("Safe.Harbor.2026.1080p.WEB-DL", false);
    let result = search::evaluate(
        &c,
        MediaDomain::Tv,
        fixture_indexer_id,
        &tv,
        SearchContext::Rss,
        now,
    )
    .await
    .unwrap();
    assert_eq!(result.disposition, Disposition::Delay);
    assert_eq!(result.not_before, Some(now + 1800));
    assert_eq!(
        result.target,
        Some(ReleaseTarget::Tv {
            series_id: 1,
            episode_ids: vec![1]
        })
    );
    let result = search::evaluate(
        &c,
        MediaDomain::Movies,
        fixture_indexer_id,
        &movie,
        SearchContext::Rss,
        now,
    )
    .await
    .unwrap();
    assert!(result.reasons.contains(&"movie_unavailable".into()));
    for (domain, item) in [(MediaDomain::Tv, &tv), (MediaDomain::Movies, &movie)] {
        assert_eq!(
            search::evaluate(
                &c,
                domain,
                fixture_indexer_id,
                item,
                SearchContext::UserSearch,
                now
            )
            .await
            .unwrap()
            .disposition,
            Disposition::Accept
        );
        assert_eq!(
            search::evaluate(
                &c,
                domain,
                fixture_indexer_id,
                item,
                SearchContext::Rss,
                now + 172800
            )
            .await
            .unwrap()
            .disposition,
            Disposition::Accept
        );
    }
    // Explicit indexer language is now trusted parsed evidence (not media-stream verification).
    // Original/concrete English match; Unknown and other languages remain rejected.
    c.execute("UPDATE movie_metadata SET original_language=1", ())
        .await
        .unwrap();
    let mut language_movie = release("Safe.Harbor.2026.1080p.WEB-DL", false);
    language_movie.metadata.languages = vec!["English".into()];
    for language in [-2, 0, 1, 57, -1] {
        c.execute(
            "UPDATE quality_profile_policies SET language_id=? WHERE media_type='movies'",
            [language],
        )
        .await
        .unwrap();
        for context in [SearchContext::UserSearch, SearchContext::Rss] {
            let result = search::evaluate(
                &c,
                MediaDomain::Movies,
                fixture_indexer_id,
                &language_movie,
                context,
                now + 172800,
            )
            .await
            .unwrap();
            assert_eq!(
                result.disposition,
                if matches!(language, -2 | 1 | -1) {
                    Disposition::Accept
                } else {
                    Disposition::Reject
                }
            );
            assert_eq!(
                result.reasons.contains(&"language_not_wanted".into()),
                !matches!(language, -2 | 1 | -1)
            );
            assert_eq!(
                search::evaluate(
                    &c,
                    MediaDomain::Tv,
                    fixture_indexer_id,
                    &tv,
                    context,
                    now + 172800
                )
                .await
                .unwrap()
                .disposition,
                Disposition::Accept
            );
        }
    }
    // Most English releases name no language. Like Radarr, take them to be in the movie's own.
    // Before a refresh has recorded that language, "Original" still accepts them, and anything that
    // needs the comparison says what is missing.
    let untagged = release("Safe.Harbor.2026.1080p.WEB-DL", false);
    let mut french = release("Safe.Harbor.2026.1080p.WEB-DL", false);
    french.metadata.languages = vec!["French".into()];
    for (original, policy, item, reason) in [
        (Some(1), -2, &untagged, None),
        (Some(1), 1, &untagged, None),
        (Some(1), 2, &untagged, Some("language_not_wanted")),
        (Some(1), -2, &french, Some("language_not_wanted")),
        (Some(2), -2, &untagged, None),
        (Some(2), -2, &french, None),
        (Some(2), 1, &untagged, Some("language_not_wanted")),
        (None, -2, &untagged, None),
        (None, 1, &untagged, Some("original_language_unknown")),
        (None, -2, &french, Some("original_language_unknown")),
        (None, 2, &french, None),
        (None, 1, &french, Some("language_not_wanted")),
    ] {
        c.execute("UPDATE movie_metadata SET original_language=?", [original])
            .await
            .unwrap();
        c.execute(
            "UPDATE quality_profile_policies SET language_id=? WHERE media_type='movies'",
            [policy],
        )
        .await
        .unwrap();
        for context in [SearchContext::UserSearch, SearchContext::Rss] {
            let decision = search::evaluate(
                &c,
                MediaDomain::Movies,
                fixture_indexer_id,
                item,
                context,
                now + 172800,
            )
            .await
            .unwrap();
            assert_eq!(
                decision.reasons,
                reason.into_iter().collect::<Vec<_>>(),
                "original {original:?} policy {policy} languages {:?}",
                item.metadata.languages
            );
        }
    }
    c.execute_batch(
        "UPDATE movie_metadata SET original_language=1;
         UPDATE quality_profile_policies SET language_id=-1 WHERE media_type='movies'",
    )
    .await
    .unwrap();
    // Pilot opts in one episode without subscribing to the season or later discoveries.
    c.execute_batch("UPDATE seasons SET monitored=0; UPDATE episodes SET monitored=0 WHERE id=2")
        .await
        .unwrap();
    let second = release("Harbor.S01E02.1080p.WEB-DL", true);
    for (item, eligible) in [(&tv, true), (&second, false)] {
        let decision = search::evaluate(
            &c,
            MediaDomain::Tv,
            fixture_indexer_id,
            item,
            SearchContext::Rss,
            now + 172800,
        )
        .await
        .unwrap();
        assert_eq!(decision.disposition == Disposition::Accept, eligible);
        assert_eq!(
            decision.reasons.contains(&"not_monitored".into()),
            !eligible
        );
    }
    c.execute_batch("UPDATE seasons SET monitored=1; UPDATE episodes SET monitored=1")
        .await
        .unwrap();
    let remake = release("Harbor.1982.1080p.WEB-DL", false);
    assert_eq!(
        search::evaluate(
            &c,
            MediaDomain::Movies,
            fixture_indexer_id,
            &remake,
            SearchContext::UserSearch,
            now
        )
        .await
        .unwrap()
        .reasons,
        vec!["no_library_match"]
    );
    let mut wrong = release("Harbor.2026.1080p.WEB-DL", false);
    wrong.metadata.categories = vec![3000];
    assert_eq!(
        search::evaluate(
            &c,
            MediaDomain::Movies,
            fixture_indexer_id,
            &wrong,
            SearchContext::UserSearch,
            now
        )
        .await
        .unwrap()
        .reasons,
        vec!["wrong_media_category"]
    );
    // Jackett files every Internet Archive item under Movies, TV and the tracker's own ID, and some
    // trackers use only IDs of their own. The other library's category alone still refuses.
    // The operator overrides that by assigning the category to this library.
    let assign =
        "UPDATE provider_scopes SET categories=?1 WHERE provider_id=?2 AND media_type='movies'";
    for (assigned, categories, allowed) in [
        ("[2000]", vec![2000, 112_696, 5000], true),
        ("[2000]", vec![112_696], true),
        ("[2000]", vec![], true),
        ("[2000]", vec![5000], false),
        ("[2000]", vec![5000, 112_696], false),
        ("[2000,5000]", vec![5000], true),
    ] {
        c.execute(
            assign,
            libsql::params![assigned, fixture_indexer_id.to_string()],
        )
        .await
        .unwrap();
        let mut mixed = release("Harbor.2026.1080p.WEB-DL", false);
        mixed.metadata.categories = categories.clone();
        let reasons = search::evaluate(
            &c,
            MediaDomain::Movies,
            fixture_indexer_id,
            &mixed,
            SearchContext::UserSearch,
            now,
        )
        .await
        .unwrap()
        .reasons;
        assert_eq!(
            !reasons.contains(&"wrong_media_category".into()),
            allowed,
            "{assigned} {categories:?}: {reasons:?}"
        );
    }
    let mut conflicting = release("Harbor.2026.1080p.WEB-DL", false);
    conflicting.facts.identifiers = indexer::ReleaseIdentifiers::Movie {
        tmdb_id: Some(999),
        imdb_id: None,
    };
    assert_eq!(
        search::evaluate(
            &c,
            MediaDomain::Movies,
            fixture_indexer_id,
            &conflicting,
            SearchContext::UserSearch,
            now
        )
        .await
        .unwrap()
        .reasons,
        vec!["no_library_match"]
    );
    c.execute_batch("INSERT INTO episode_files(id,series_id,path) VALUES(1,1,'/synthetic/tv/old'); UPDATE episodes SET episode_file_id=1 WHERE id=1; INSERT INTO file_metadata(media_type,episode_file_id,quality_id) VALUES('tv',1,5)").await.unwrap();
    assert_eq!(
        search::evaluate(
            &c,
            MediaDomain::Tv,
            fixture_indexer_id,
            &tv,
            SearchContext::UserSearch,
            now
        )
        .await
        .unwrap()
        .disposition,
        Disposition::Accept
    );
    c.execute("UPDATE file_metadata SET quality_id=3", ())
        .await
        .unwrap();
    // Equal quality and score (0 <= 0) at both cutoffs: Sonarr's disk CutoffNotMet gate
    // rejects as cutoff met before IsUpgradable would report the non-improving score.
    assert!(
        search::evaluate(
            &c,
            MediaDomain::Tv,
            fixture_indexer_id,
            &tv,
            SearchContext::UserSearch,
            now
        )
        .await
        .unwrap()
        .reasons
        .contains(&"cutoff_met".into())
    );
    // An existing file whose quality is unknown, not in the profile or not recorded at all ranks
    // below every allowed quality. Upgrades still have to be on.
    for (change, allowed) in [
        ("UPDATE file_metadata SET quality_id=NULL", true),
        ("UPDATE file_metadata SET quality_id=1", true),
        ("DELETE FROM file_metadata", true),
        (
            "UPDATE quality_profile_policies SET upgrade_allowed=0",
            false,
        ),
        (
            "UPDATE quality_profile_policies SET upgrade_allowed=1",
            true,
        ),
    ] {
        c.execute(change, ()).await.unwrap();
        let decision = search::evaluate(
            &c,
            MediaDomain::Tv,
            fixture_indexer_id,
            &tv,
            SearchContext::UserSearch,
            now,
        )
        .await
        .unwrap();
        let expected: &[&str] = if allowed { &[] } else { &["upgrades_disabled"] };
        assert_eq!(decision.reasons, expected, "{change}");
    }
    // Later assertions change this row's quality again.
    c.execute(
        "INSERT INTO file_metadata(media_type,episode_file_id,quality_id) VALUES('tv',1,3)",
        (),
    )
    .await
    .unwrap();
    c.execute("UPDATE episodes SET episode_file_id=NULL", ())
        .await
        .unwrap();

    c.execute(
        "UPDATE episodes SET air_date_utc='2027-01-01 00:00:00' WHERE id=1",
        (),
    )
    .await
    .unwrap();
    // With no active air-date restriction, future episodes have no blanket RSS veto.
    // Precise publication/grace and pack rules are exercised separately below.
    assert!(
        !search::evaluate(
            &c,
            MediaDomain::Tv,
            fixture_indexer_id,
            &tv,
            SearchContext::Rss,
            now
        )
        .await
        .unwrap()
        .reasons
        .contains(&"episode_not_aired".into())
    );
    c.execute("UPDATE episodes SET air_date_utc='2026-09-23 12:00:00'", ())
        .await
        .unwrap();
    c.execute(
        "UPDATE quality_profile_policies SET cutoff_format_score=10 WHERE profile_id=1",
        (),
    )
    .await
    .unwrap();
    // A nonzero format cutoff is supported; without matching formats it adds no rejection.
    assert!(
        !search::evaluate(
            &c,
            MediaDomain::Tv,
            fixture_indexer_id,
            &tv,
            SearchContext::UserSearch,
            now
        )
        .await
        .unwrap()
        .reasons
        .contains(&"custom_format_policy_unsupported".into())
    );
    c.execute(
        "UPDATE quality_profile_policies SET cutoff_format_score=0",
        (),
    )
    .await
    .unwrap();
    c.execute_batch("UPDATE library_settings SET use_scene_numbering=1 WHERE media_type='tv'; UPDATE episodes SET scene_season_number=1,scene_episode_number=1;").await.unwrap();
    let pack = release("Harbor.S01E01E02.1080p.WEB-DL", true);
    assert_eq!(
        search::evaluate(
            &c,
            MediaDomain::Tv,
            fixture_indexer_id,
            &pack,
            SearchContext::UserSearch,
            now
        )
        .await
        .unwrap()
        .reasons,
        vec!["no_library_match"]
    );
    // An alternate scene coordinate in another season is a valid automation target.
    c.execute_batch("INSERT INTO series_scene_coordinates(episode_id,series_id,tvdb_season,tvdb_episode,scene_season,scene_episode,slot)
        VALUES(1,1,1,1,5,7,'scene_2');").await.unwrap();
    let alternate = search::evaluate(
        &c,
        MediaDomain::Tv,
        fixture_indexer_id,
        &release("Harbor.S05E07.1080p.WEB-DL", true),
        SearchContext::UserSearch,
        now,
    )
    .await
    .unwrap();
    assert_eq!(
        alternate.target,
        Some(ReleaseTarget::Tv {
            series_id: 1,
            episode_ids: vec![1]
        })
    );
    c.execute(
        "UPDATE library_settings SET use_scene_numbering=0 WHERE media_type='tv'",
        (),
    )
    .await
    .unwrap();
    c.execute("UPDATE movie_metadata SET status='deleted'", ())
        .await
        .unwrap();
    assert!(
        search::evaluate(
            &c,
            MediaDomain::Movies,
            fixture_indexer_id,
            &movie,
            SearchContext::UserSearch,
            now
        )
        .await
        .unwrap()
        .reasons
        .contains(&"movie_deleted".into())
    );
    c.execute("UPDATE movie_metadata SET status=NULL", ())
        .await
        .unwrap();
    c.execute_batch("INSERT INTO movie_metadata(id,tmdb_id,title,year,runtime) VALUES(2,202,'Harbor',2026,100); INSERT INTO movies(id,metadata_id,path) VALUES(2,2,'/synthetic/duplicate');").await.unwrap();
    assert_eq!(
        search::evaluate(
            &c,
            MediaDomain::Movies,
            fixture_indexer_id,
            &release("Harbor.2026.1080p.WEB-DL", false),
            SearchContext::UserSearch,
            now
        )
        .await
        .unwrap()
        .reasons,
        vec!["ambiguous_library_match"]
    );
    c.execute("DELETE FROM movies WHERE id=2", ())
        .await
        .unwrap();
    // Equal-quality group membership is one rank; a different catalog ID is not an upgrade.
    c.execute_batch("INSERT INTO quality_profile_groups(id,profile_id,name,position,allowed) VALUES(1,1,'WEB',0,1); UPDATE quality_profile_policies SET cutoff_quality_id=NULL,cutoff_group_id=1 WHERE profile_id=1; UPDATE quality_profile_items SET group_id=1 WHERE profile_id=1; UPDATE episodes SET episode_file_id=1 WHERE id=1; UPDATE file_metadata SET quality_id=5 WHERE episode_file_id=1;").await.unwrap();
    assert!(
        search::evaluate(
            &c,
            MediaDomain::Tv,
            fixture_indexer_id,
            &tv,
            SearchContext::UserSearch,
            now
        )
        .await
        .unwrap()
        .reasons
        .contains(&"cutoff_met".into())
    );
    c.execute_batch("UPDATE quality_profile_items SET group_id=NULL WHERE profile_id=1; UPDATE quality_profile_policies SET cutoff_quality_id=3,cutoff_group_id=NULL WHERE profile_id=1; DELETE FROM quality_profile_groups WHERE id=1; UPDATE episodes SET episode_file_id=NULL;").await.unwrap();
    // Overflow must fail even when the first row already looks like a unique match.
    c.execute_batch("WITH RECURSIVE n(x) AS (SELECT 2 UNION ALL SELECT x+1 FROM n WHERE x<10001) INSERT INTO series(id,title,path) SELECT x,'Other '||x,'/synthetic/extra/'||x FROM n;").await.unwrap();
    assert_eq!(
        search::evaluate(
            &c,
            MediaDomain::Tv,
            fixture_indexer_id,
            &tv,
            SearchContext::UserSearch,
            now
        )
        .await
        .unwrap_err()
        .0,
        "library_match_limit"
    );
    c.execute("DELETE FROM series WHERE id>1", ())
        .await
        .unwrap();
    c.execute_batch("WITH RECURSIVE n(x) AS (SELECT 3 UNION ALL SELECT x+1 FROM n WHERE x<10001) INSERT INTO episodes(id,series_id,season,number,title) SELECT x,1,1,x,'Other' FROM n;").await.unwrap();
    assert_eq!(
        search::evaluate(
            &c,
            MediaDomain::Tv,
            fixture_indexer_id,
            &tv,
            SearchContext::UserSearch,
            now
        )
        .await
        .unwrap_err()
        .0,
        "episode_match_limit"
    );
    c.execute("DELETE FROM episodes WHERE id>2", ())
        .await
        .unwrap();
    // Both read-only HTTP search and RSS evaluator consume the same real Torznab parser.
    async fn feed(axum::extract::OriginalUri(uri): axum::extract::OriginalUri) -> String {
        if uri.query().unwrap_or("").contains("t=caps") {
            return r#"<caps><limits max="100" default="10"/><searching><search available="yes" supportedParams="q"/><tv-search available="yes" supportedParams="q,tvdbid,season,ep"/><movie-search available="yes" supportedParams="q,tmdbid"/></searching><categories><category id="5000"><subcat id="5030"/></category><category id="2000"><subcat id="2030"/></category></categories></caps>"#.into();
        }
        let tv = uri.query().unwrap_or("").contains("tvsearch");
        let (title, category) = if tv {
            ("Harbor.S01E01.1080p.WEB-DL", 5030)
        } else {
            ("Harbor.2026.1080p.WEB-DL", 2030)
        };
        format!(
            r#"<rss xmlns:torznab="http://torznab.com/schemas/2015/feed"><channel><item><title>{title}</title><guid>PRIVATE_GUID</guid><pubDate>Thu, 24 Sep 2026 12:00:00 +0000</pubDate><link>https://example.invalid/PRIVATE_LOCATOR</link><torznab:attr name="category" value="{category}"/><torznab:attr name="size" value="1073741824"/></item></channel></rss>"#
        )
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/api", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            axum::Router::new().route("/api", axum::routing::get(feed)),
        )
        .await
        .unwrap()
    });
    let (providers, transport) = hrrdarr::providers::router_with_refresh(db.clone(), None);
    let app = providers.merge(search::router(db.clone(), transport));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let api = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .unwrap();
    let response=client.post(format!("{base}/api/v1/providers")).header("content-type","application/json").body(serde_json::json!({"name":"Test","enabled":true,"priority":1,"settings":{"implementation":"torznab","endpoint":endpoint,"tv":{"categories":[5030],"anime_categories":[]},"movies":{"categories":[2030]}}}).to_string()).send().await.unwrap();
    assert_eq!(response.status(), 201);
    let provider: serde_json::Value =
        serde_json::from_str(&response.text().await.unwrap()).unwrap();
    for media in ["episode", "movie"] {
        let response=client.post(format!("{base}/api/v1/release-search")).header("content-type","application/json").body(serde_json::json!({"provider_id":provider["id"],"provider_revision":1,"target":{"media_type":media,"id":1},"offset":0,"query_index":0,"limit":10}).to_string()).send().await.unwrap();
        let status = response.status();
        let body = response.text().await.unwrap();
        assert_eq!(status, 200, "{body}");
        assert!(!body.contains("PRIVATE_"));
        let value: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(
            value["items"][0]["decision"]["disposition"], "accept",
            "{value}"
        );
    }

    // The release names no language, so it is taken to be in the movie's own (1, English).
    c.execute("UPDATE movie_metadata SET original_language=1", ())
        .await
        .unwrap();
    for language in [-2, 1, 57, -1] {
        c.execute(
            "UPDATE quality_profile_policies SET language_id=? WHERE media_type='movies'",
            [language],
        )
        .await
        .unwrap();
        let response = client.post(format!("{base}/api/v1/release-search"))
            .header("content-type", "application/json").body(serde_json::json!({"provider_id":provider["id"],"provider_revision":1,"target":{"media_type":"movie","id":1},"offset":0,"query_index":0,"limit":10}).to_string())
            .send().await.unwrap().error_for_status().unwrap().text().await.unwrap();
        let value: serde_json::Value = serde_json::from_str(&response).unwrap();
        assert_eq!(
            value["items"][0]["decision"]["disposition"],
            if language != 57 { "accept" } else { "reject" }
        );
        assert_eq!(
            value["items"][0]["decision"]["reasons"]
                .as_array()
                .unwrap()
                .contains(&serde_json::json!("language_not_wanted")),
            language == 57
        );
    }

    let response = client
        .get(format!("{base}/api/v1/release-policies/tv?unknown=1"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 400);
    let response = client
        .put(format!("{base}/api/v1/release-policies/tv"))
        .header("content-type", "application/json")
        .body(r#"{"torrent_delay_minutes":0,"usenet_delay_minutes":0,"availability_delay_days":1}"#)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 400);
    let response = client
        .put(format!("{base}/api/v1/release-policies/movies"))
        .header("content-type", "application/json")
        .body(
            r#"{"torrent_delay_minutes":30,"usenet_delay_minutes":60,"availability_delay_days":2}"#,
        )
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(
        c.query(
            "SELECT availability_delay_days FROM release_delay_policies WHERE media_type='movies'",
            ()
        )
        .await
        .unwrap()
        .next()
        .await
        .unwrap()
        .unwrap()
        .get::<i64>(0)
        .unwrap(),
        2
    );
    api.abort();
    server.abort();
    let _ = api.await;
    let _ = server.await;
    drop(c);
    drop(db);
}

// scn.002 follow-up: decision::evaluate's own Absolute (anime) numbering arm had the same
// scene-absolute-number-vs-plain-column gap search::downloaded::evaluate's first draft had --
// no fallback, so an empty or ambiguous scene_absolute_episode_number match silently rejected a
// real anime release at search/decision time instead of falling back to absolute_episode_number
// (mirrors downloaded::match_absolute and upstream ParsingService.GetAnimeEpisodes). This test
// exercises the three cases that distinguish "no fallback" from "fallback, discard-not-reject":
// an empty scene-column result, an ambiguous (multi-hit) scene-column result, and a genuine
// plain-column duplicate that must still fail once the fallback runs.
#[tokio::test]
async fn anime_scene_absolute_falls_back_to_plain_column_at_decision_time() {
    let _serial = TERM_ADMISSION.lock().await;
    let path = std::env::temp_dir().join(format!("hrrdarr-release-anime-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&path).unwrap();
    let _scratch = Scratch(path.clone());
    let db = Database::open_local(path.join("test.db")).await.unwrap();
    let c = db.connect().await.unwrap();
    let fixture_indexer_id = fixture_indexer(&c).await;
    c.execute_batch(
        "INSERT INTO quality_profiles VALUES(1,'tv','HD');\
         INSERT INTO quality_profile_items(profile_id,media_type,quality_id,position,allowed)VALUES(1,'tv',3,0,1);\
         INSERT INTO quality_profile_policies(profile_id,media_type,upgrade_allowed,cutoff_quality_id,min_format_score,cutoff_format_score,min_upgrade_format_score,language_id)VALUES(1,'tv',1,3,0,0,1,NULL);\
         INSERT INTO release_delay_policies VALUES('tv',0,0,0);\
         INSERT INTO series(id,title,path)VALUES(1,'Aurora','/synthetic/tv-anime');\
         INSERT INTO seasons(series_id,number)VALUES(1,1);\
         INSERT INTO library_settings(media_type,series_id,quality_profile_id,series_type,use_scene_numbering)VALUES('tv',1,1,'anime',1);\
         INSERT INTO episodes(id,series_id,season,number,title,runtime,absolute_episode_number,scene_absolute_episode_number)VALUES\
            (1,1,1,1,'No scene mapping, falls back to the plain column',45,51,NULL),\
            (2,1,1,2,'Shares a scene number but unique on the plain column',45,60,60),\
            (3,1,1,3,'Collides on the scene number only',45,70,60),\
            (4,1,1,4,'Duplicate on the plain column too',45,80,NULL),\
            (5,1,1,5,'Second duplicate on the plain column',45,80,NULL);",
    )
    .await
    .unwrap();
    let now = chrono::DateTime::parse_from_rfc3339("2026-09-26T12:00:00Z")
        .unwrap()
        .timestamp();

    // Empty scene-column result (no episode has scene_absolute_episode_number=51): discarded,
    // not rejected -- falls back to absolute_episode_number, which uniquely resolves to
    // episode 1.
    let empty_scene = release("Aurora - 051 1080p WEB-DL", true);
    let result = search::evaluate(
        &c,
        MediaDomain::Tv,
        fixture_indexer_id,
        &empty_scene,
        SearchContext::UserSearch,
        now,
    )
    .await
    .unwrap();
    assert_eq!(
        result.disposition,
        Disposition::Accept,
        "{:?}",
        result.reasons
    );
    assert_eq!(
        result.target,
        Some(ReleaseTarget::Tv {
            series_id: 1,
            episode_ids: vec![1]
        })
    );

    // Ambiguous scene-column result (episodes 2 and 3 both have scene_absolute_episode_number=60):
    // discarded, not rejected -- falls back to absolute_episode_number=60, which only episode 2
    // has (episode 3's plain column is 70), so the fallback still resolves uniquely.
    let ambiguous_scene = release("Aurora - 060 1080p WEB-DL", true);
    let result = search::evaluate(
        &c,
        MediaDomain::Tv,
        fixture_indexer_id,
        &ambiguous_scene,
        SearchContext::UserSearch,
        now,
    )
    .await
    .unwrap();
    assert_eq!(
        result.disposition,
        Disposition::Accept,
        "{:?}",
        result.reasons
    );
    assert_eq!(
        result.target,
        Some(ReleaseTarget::Tv {
            series_id: 1,
            episode_ids: vec![2]
        })
    );

    // Once the scene column is empty/ambiguous and matching falls back to the plain column,
    // a genuine duplicate there (episodes 4 and 5 both have absolute_episode_number=80) is a
    // real, unresolved ambiguity -- the series never becomes a complete/unique candidate.
    let plain_duplicate = release("Aurora - 080 1080p WEB-DL", true);
    let result = search::evaluate(
        &c,
        MediaDomain::Tv,
        fixture_indexer_id,
        &plain_duplicate,
        SearchContext::UserSearch,
        now,
    )
    .await
    .unwrap();
    assert_eq!(result.reasons, vec!["no_library_match"]);
}

/// #645: Newznab items often carry tvmazeid, rageid or tmdbid next to the TVDB id. Those
/// extra ids must not block a TVDB match; without a TVDB id a stored TMDB id matches, and
/// TVmaze/TVRage-only items keep the title path.
#[tokio::test]
async fn tv_extra_identity_ids_never_block_tvdb_and_tmdb_falls_back() {
    let _serial = TERM_ADMISSION.lock().await;
    let path = std::env::temp_dir().join(format!("hrrdarr-release-ids-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&path).unwrap();
    let _scratch = Scratch(path.clone());
    let db = Database::open_local(path.join("test.db")).await.unwrap();
    let c = db.connect().await.unwrap();
    let fixture_indexer_id = fixture_indexer(&c).await;
    c.execute_batch(
        "INSERT INTO quality_profiles VALUES(1,'tv','HD');\
         INSERT INTO quality_profile_items(profile_id,media_type,quality_id,position,allowed)VALUES(1,'tv',3,0,1);\
         INSERT INTO quality_profile_policies(profile_id,media_type,upgrade_allowed,cutoff_quality_id,min_format_score,cutoff_format_score,min_upgrade_format_score,language_id)VALUES(1,'tv',1,3,0,0,1,NULL);\
         INSERT INTO release_delay_policies VALUES('tv',0,0,0);\
         INSERT INTO series(id,tvdb_id,title,path,tmdb_id)VALUES(1,101,'Harbor','/synthetic/tv-ids',301);\
         INSERT INTO seasons(series_id,number)VALUES(1,1);\
         INSERT INTO library_settings(media_type,series_id,quality_profile_id,series_type,use_scene_numbering)VALUES('tv',1,1,'standard',0);\
         INSERT INTO episodes(id,series_id,season,number,title,runtime)VALUES(1,1,1,1,'Pilot',45);\
         UPDATE episodes SET air_date_utc='2026-09-23 12:00:00';",
    )
    .await
    .unwrap();
    let now = 1790253000;
    fn ids(
        item: &mut indexer::Release,
        tvdb: Option<u32>,
        maze: Option<u32>,
        rage: Option<u32>,
        tmdb: Option<u32>,
    ) {
        let indexer::ReleaseIdentifiers::Tv {
            tvdb_id,
            tvmaze_id,
            tvrage_id,
            tmdb_id,
            ..
        } = &mut item.facts.identifiers
        else {
            unreachable!()
        };
        *tvdb_id = tvdb;
        *tvmaze_id = maze;
        *tvrage_id = rage;
        *tmdb_id = tmdb;
    }
    let target = Some(ReleaseTarget::Tv {
        series_id: 1,
        episode_ids: vec![1],
    });
    let mut item = release("Harbor.S01E01.1080p.WEB-DL", true);
    let mut alias = release("Safe.Harbor.S01E01.1080p.WEB-DL", true);
    // The TVDB id stays authoritative even when the other ids disagree with it.
    ids(&mut item, Some(101), Some(9), Some(8), Some(7));
    for context in [SearchContext::Rss, SearchContext::UserSearch] {
        let decision =
            search::evaluate(&c, MediaDomain::Tv, fixture_indexer_id, &item, context, now)
                .await
                .unwrap();
        assert_eq!(
            decision.target, target,
            "{context:?} {:?}",
            decision.reasons
        );
    }
    // Without a TVDB id, the stored TMDB id matches even when the title does not.
    ids(&mut alias, None, Some(9), Some(8), Some(301));
    let decision = search::evaluate(
        &c,
        MediaDomain::Tv,
        fixture_indexer_id,
        &alias,
        SearchContext::UserSearch,
        now,
    )
    .await
    .unwrap();
    assert_eq!(decision.target, target, "{:?}", decision.reasons);
    // TVmaze and TVRage ids are not stored; the title path still admits the release.
    ids(&mut item, None, Some(9), Some(8), None);
    let decision = search::evaluate(
        &c,
        MediaDomain::Tv,
        fixture_indexer_id,
        &item,
        SearchContext::UserSearch,
        now,
    )
    .await
    .unwrap();
    assert_eq!(decision.target, target, "{:?}", decision.reasons);
    // An unknown TMDB id does not remove the title path either.
    ids(&mut item, None, Some(9), Some(8), Some(999));
    let decision = search::evaluate(
        &c,
        MediaDomain::Tv,
        fixture_indexer_id,
        &item,
        SearchContext::UserSearch,
        now,
    )
    .await
    .unwrap();
    assert_eq!(decision.target, target, "{:?}", decision.reasons);
    // A wrong TVDB id is still refused; the fallback ids only apply without one.
    ids(&mut item, Some(999), Some(9), Some(8), Some(301));
    let decision = search::evaluate(
        &c,
        MediaDomain::Tv,
        fixture_indexer_id,
        &item,
        SearchContext::UserSearch,
        now,
    )
    .await
    .unwrap();
    assert_eq!(decision.reasons, ["no_library_match"]);
    // Without any stored id or a matching title there is no match.
    ids(&mut alias, None, Some(9), Some(8), None);
    let decision = search::evaluate(
        &c,
        MediaDomain::Tv,
        fixture_indexer_id,
        &alias,
        SearchContext::UserSearch,
        now,
    )
    .await
    .unwrap();
    assert_eq!(decision.reasons, ["no_library_match"]);
}

/// #646 review: a unique scene match wins over an unmapped episode's ordinary collision;
/// the ordinary fallback only applies when nothing matches by scene.
#[tokio::test]
async fn scene_match_takes_precedence_over_unmapped_ordinary_collision() {
    let _serial = TERM_ADMISSION.lock().await;
    let path = std::env::temp_dir().join(format!("hrrdarr-scene-pre-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&path).unwrap();
    let _scratch = Scratch(path.clone());
    let db = Database::open_local(path.join("test.db")).await.unwrap();
    let c = db.connect().await.unwrap();
    let fixture_indexer_id = fixture_indexer(&c).await;
    c.execute_batch(
        "INSERT INTO quality_profiles VALUES(1,'tv','HD');\
         INSERT INTO quality_profile_items(profile_id,media_type,quality_id,position,allowed)VALUES(1,'tv',3,0,1);\
         INSERT INTO quality_profile_policies(profile_id,media_type,upgrade_allowed,cutoff_quality_id,min_format_score,cutoff_format_score,min_upgrade_format_score,language_id)VALUES(1,'tv',1,3,0,0,1,NULL);\
         INSERT INTO release_delay_policies VALUES('tv',0,0,0);\
         INSERT INTO series(id,tvdb_id,title,path)VALUES(1,101,'Harbor','/synthetic/tv-pre');\
         INSERT INTO seasons(series_id,number)VALUES(1,1),(1,2),(1,3);\
         INSERT INTO library_settings(media_type,series_id,quality_profile_id,series_type,use_scene_numbering)VALUES('tv',1,1,'standard',1);\
         INSERT INTO episodes(id,series_id,season,number,title,runtime,scene_season_number,scene_episode_number)VALUES(1,1,1,1,'Pilot',45,2,1);\
         INSERT INTO episodes(id,series_id,season,number,title,runtime)VALUES(2,1,2,1,'Collision',45),(3,1,3,1,'Unmapped',45);\
         UPDATE episodes SET air_date_utc='2026-09-23 12:00:00';",
    )
    .await
    .unwrap();
    let now = 1790253000;
    // Episode 1 is scene 2x01; unmapped episode 2 is ordinary 2x01. The scene match wins.
    let item = release("Harbor.S02E01.1080p.WEB-DL", true);
    let decision = search::evaluate(
        &c,
        MediaDomain::Tv,
        fixture_indexer_id,
        &item,
        SearchContext::UserSearch,
        now,
    )
    .await
    .unwrap();
    assert_eq!(
        decision.target,
        Some(ReleaseTarget::Tv {
            series_id: 1,
            episode_ids: vec![1]
        }),
        "{:?}",
        decision.reasons
    );
    // Without any scene match the unmapped episode's ordinary numbers still admit it.
    let item = release("Harbor.S03E01.1080p.WEB-DL", true);
    let decision = search::evaluate(
        &c,
        MediaDomain::Tv,
        fixture_indexer_id,
        &item,
        SearchContext::UserSearch,
        now,
    )
    .await
    .unwrap();
    assert_eq!(
        decision.target,
        Some(ReleaseTarget::Tv {
            series_id: 1,
            episode_ids: vec![3]
        }),
        "{:?}",
        decision.reasons
    );
}

#[tokio::test]
async fn cross_type_numbering_resolves_identity_before_policy_facts() {
    let _serial = TERM_ADMISSION.lock().await;
    let path =
        std::env::temp_dir().join(format!("hrrdarr-cross-numbering-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&path).unwrap();
    let _scratch = Scratch(path.clone());
    let db = Database::open_local(path.join("db")).await.unwrap();
    let c = db.connect().await.unwrap();
    let fixture_indexer_id = fixture_indexer(&c).await;
    c.execute_batch("INSERT INTO series(id,title,path)VALUES(1,'Harbor','/synthetic/harbor');INSERT INTO seasons(series_id,number,monitored)VALUES(1,0,0),(1,1,1);INSERT INTO episodes(id,series_id,season,number,title,runtime,air_date,air_date_utc,absolute_episode_number,monitored)VALUES(1,1,1,1,'Regular',45,'2020-01-01','2020-01-01T00:00:00Z',23,1),(2,1,0,1,'Unmonitored special',NULL,'2020-01-01',NULL,NULL,0);INSERT INTO quality_profiles VALUES(1,'tv','HD');INSERT INTO quality_profile_items(profile_id,media_type,quality_id,position,allowed)VALUES(1,'tv',3,0,1);INSERT INTO quality_profile_policies(profile_id,media_type,upgrade_allowed,cutoff_quality_id,min_format_score,cutoff_format_score,min_upgrade_format_score,language_id)VALUES(1,'tv',1,3,0,0,1,NULL);INSERT INTO library_settings(media_type,series_id,quality_profile_id,series_type,use_scene_numbering)VALUES('tv',1,1,'daily',0);INSERT INTO release_delay_policies VALUES('tv',0,0,0);").await.unwrap();
    let daily = release("Harbor.2020.01.01.1080p.WEB-DL", true);
    let absolute = release("Harbor - 023 1080p WEB-DL", true);
    for kind in ["daily", "anime", "standard"] {
        c.execute(
            "UPDATE library_settings SET series_type=? WHERE series_id=1",
            [kind],
        )
        .await
        .unwrap();
        for context in [SearchContext::Rss, SearchContext::UserSearch] {
            let result = search::evaluate(
                &c,
                MediaDomain::Tv,
                fixture_indexer_id,
                &daily,
                context,
                1800000000,
            )
            .await
            .unwrap();
            // The excluded special's monitoring/date/runtime must not reject the regular airing.
            assert_eq!(
                result.disposition == Disposition::Accept,
                kind != "standard",
                "{kind}: {:?}",
                result.reasons
            );
            if kind != "standard" {
                assert_eq!(
                    result.target,
                    Some(ReleaseTarget::Tv {
                        series_id: 1,
                        episode_ids: vec![1]
                    })
                );
            }
            let result = search::evaluate(
                &c,
                MediaDomain::Tv,
                fixture_indexer_id,
                &absolute,
                context,
                1800000000,
            )
            .await
            .unwrap();
            assert_eq!(
                result.disposition,
                Disposition::Accept,
                "{kind}: {:?}",
                result.reasons
            );
            assert_eq!(
                result.target,
                Some(ReleaseTarget::Tv {
                    series_id: 1,
                    episode_ids: vec![1]
                })
            );
        }
    }
    c.execute_batch("UPDATE library_settings SET series_type='anime' WHERE series_id=1;INSERT INTO episodes(id,series_id,season,number,title,runtime,air_date,air_date_utc,absolute_episode_number)VALUES(3,1,1,2,'Duplicate',45,'2020-01-01','2020-01-01T00:00:00Z',23);").await.unwrap();
    for item in [&daily, &absolute] {
        assert_ne!(
            search::evaluate(
                &c,
                MediaDomain::Tv,
                fixture_indexer_id,
                item,
                SearchContext::UserSearch,
                1800000000
            )
            .await
            .unwrap()
            .disposition,
            Disposition::Accept
        );
    }
    c.execute_batch(
        "UPDATE episodes SET air_date=NULL,absolute_episode_number=NULL WHERE id IN(1,3);",
    )
    .await
    .unwrap();
    assert_ne!(
        search::evaluate(
            &c,
            MediaDomain::Tv,
            fixture_indexer_id,
            &absolute,
            SearchContext::UserSearch,
            1800000000
        )
        .await
        .unwrap()
        .disposition,
        Disposition::Accept
    );
    // A sole special is an exact date match; unlike the former regular/special pair,
    // its own monitoring/runtime/airing state must now satisfy the ordinary policy checks.
    c.execute_batch("UPDATE seasons SET monitored=1 WHERE number=0;UPDATE episodes SET monitored=1,runtime=45,air_date_utc='2020-01-01T00:00:00Z' WHERE id=2;").await.unwrap();
    let special = search::evaluate(
        &c,
        MediaDomain::Tv,
        fixture_indexer_id,
        &daily,
        SearchContext::Rss,
        1800000000,
    )
    .await
    .unwrap();
    assert_eq!(
        special.disposition,
        Disposition::Accept,
        "{:?}",
        special.reasons
    );
    assert_eq!(
        special.target,
        Some(ReleaseTarget::Tv {
            series_id: 1,
            episode_ids: vec![2]
        })
    );
    c.execute_batch("INSERT INTO episodes(series_id,season,number,title,runtime,air_date)VALUES(1,0,2,'Another special',45,'2020-01-01');").await.unwrap();
    assert_ne!(
        search::evaluate(
            &c,
            MediaDomain::Tv,
            fixture_indexer_id,
            &daily,
            SearchContext::UserSearch,
            1800000000
        )
        .await
        .unwrap()
        .disposition,
        Disposition::Accept
    );
}

#[tokio::test]
async fn factual_revisions_apply_domain_policy_to_every_current_file() {
    let _serial = TERM_ADMISSION.lock().await;
    let scratch = Scratch(std::env::temp_dir().join(format!(
        "hrrdarr-revision-decisions-{}",
        uuid::Uuid::new_v4()
    )));
    std::fs::create_dir_all(&scratch.0).unwrap();
    let db = Database::open_local(scratch.0.join("db")).await.unwrap();
    let c = db.connect().await.unwrap();
    let fixture_indexer_id = fixture_indexer(&c).await;
    c.execute_batch("INSERT INTO series(id,title,path)VALUES(1,'Harbor','/fictional-tv'); INSERT INTO seasons(series_id,number)VALUES(1,1); INSERT INTO episode_files(id,series_id,path)VALUES(1,1,'/fictional-tv/old.mkv'); INSERT INTO episodes(id,series_id,season,number,title,runtime,air_date_utc,episode_file_id)VALUES(1,1,1,1,'Pilot',45,'2020-01-01 00:00:00',1); INSERT INTO movie_metadata(id,title,year,runtime,digital_release)VALUES(1,'Harbor',2020,100,'2020-01-01 00:00:00'); INSERT INTO movies(id,metadata_id,path)VALUES(1,1,'/fictional-movie'); INSERT INTO movie_files(id,movie_id,path)VALUES(1,1,'/fictional-movie/old.mkv'); INSERT INTO file_metadata(media_type,episode_file_id,quality_id,revision_json,release_group,date_added)VALUES('tv',1,3,'{\"version\":1,\"real\":0,\"is_repack\":false}','TEAM','2026-09-24T00:00:00Z'); INSERT INTO file_metadata(media_type,movie_file_id,quality_id,revision_json,release_group,date_added)VALUES('movies',1,3,'{\"version\":1,\"real\":0,\"is_repack\":false}','TEAM','2026-09-24T00:00:00Z'); INSERT INTO quality_profiles VALUES(1,'tv','HD'),(2,'movies','HD'); INSERT INTO quality_profile_items(profile_id,media_type,quality_id,position,allowed)VALUES(1,'tv',3,0,1),(2,'movies',3,0,1); INSERT INTO quality_profile_policies(profile_id,media_type,upgrade_allowed,cutoff_quality_id,min_format_score,cutoff_format_score,min_upgrade_format_score,language_id)VALUES(1,'tv',1,3,0,100,1,NULL),(2,'movies',1,3,0,100,1,-1); INSERT INTO library_settings(media_type,series_id,quality_profile_id,series_type,use_scene_numbering)VALUES('tv',1,1,'standard',0); INSERT INTO library_settings(media_type,movie_id,quality_profile_id,minimum_availability)VALUES('movies',1,2,'released'); INSERT INTO release_delay_policies VALUES('tv',0,0,0),('movies',0,0,0); UPDATE quality_definitions SET min_size=0,max_size=NULL WHERE quality_id=3;").await.unwrap();
    let now = chrono::DateTime::parse_from_rfc3339("2026-09-24T12:00:00Z")
        .unwrap()
        .timestamp();
    for (media, tv) in [(MediaDomain::Tv, true), (MediaDomain::Movies, false)] {
        let domain = if tv { "tv" } else { "movies" };
        let stem = if tv {
            "Harbor.S01E01.1080p.WEB-DL"
        } else {
            "Harbor.2020.1080p.WEB-DL"
        };
        c.execute(
            "UPDATE import_policies SET unmonitor_deleted_files=1 WHERE media_type=?",
            [domain],
        )
        .await
        .unwrap();
        for context in [SearchContext::Rss, SearchContext::UserSearch] {
            let decision = search::evaluate(
                &c,
                media,
                fixture_indexer_id,
                &release(stem, tv),
                context,
                now,
            )
            .await
            .unwrap();
            assert_eq!(
                decision.reasons.contains(&"file_missing_on_disk".into()),
                context == SearchContext::Rss
            );
        }
        c.execute(
            "UPDATE import_policies SET unmonitor_deleted_files=0 WHERE media_type=?",
            [domain],
        )
        .await
        .unwrap();
        for mode in ["prefer_and_upgrade", "do_not_upgrade", "do_not_prefer"] {
            c.execute("UPDATE revision_policies SET mode=?,revision=revision+1,locally_edited=1 WHERE media_type=?",libsql::params![mode,domain]).await.unwrap();
            for context in [SearchContext::UserSearch, SearchContext::Rss] {
                let decision = search::evaluate(
                    &c,
                    media,
                    fixture_indexer_id,
                    &release(&format!("{stem}.PROPER-team"), tv),
                    context,
                    now,
                )
                .await
                .unwrap();
                let accepted = mode != "do_not_prefer"
                    && (mode != "do_not_upgrade" || context == SearchContext::UserSearch);
                assert_eq!(
                    decision.disposition == Disposition::Accept,
                    accepted,
                    "{domain}/{mode}/{context:?}: {:?}",
                    decision.reasons
                );
                if context == SearchContext::Rss && mode == "do_not_upgrade" {
                    assert!(
                        decision
                            .reasons
                            .contains(&"revision_upgrade_disabled".into())
                    );
                }
            }
            let repack = search::evaluate(
                &c,
                media,
                fixture_indexer_id,
                &release(&format!("{stem}.RERIP2-team"), tv),
                SearchContext::UserSearch,
                now,
            )
            .await
            .unwrap();
            if mode == "prefer_and_upgrade" {
                assert_eq!(
                    repack.disposition,
                    Disposition::Accept,
                    "{:?}",
                    repack.reasons
                );
            }
            if mode == "do_not_upgrade" {
                assert!(repack.reasons.contains(&"repack_upgrade_disabled".into()));
            }
        }
        c.execute("UPDATE revision_policies SET mode='prefer_and_upgrade',revision=revision+1 WHERE media_type=?",[domain]).await.unwrap();
        c.execute(
            "UPDATE file_metadata SET date_added='2020-01-01T00:00:00Z' WHERE media_type=?",
            [domain],
        )
        .await
        .unwrap();
        let old = search::evaluate(
            &c,
            media,
            fixture_indexer_id,
            &release(&format!("{stem}.PROPER-team"), tv),
            SearchContext::Rss,
            now,
        )
        .await
        .unwrap();
        assert!(old.reasons.contains(&"revision_too_old".into()));
        let searched = search::evaluate(
            &c,
            media,
            fixture_indexer_id,
            &release(&format!("{stem}.PROPER-team"), tv),
            SearchContext::UserSearch,
            now,
        )
        .await
        .unwrap();
        assert_eq!(searched.disposition, Disposition::Accept);
        c.execute(
            "UPDATE file_metadata SET release_group=NULL WHERE media_type=?",
            [domain],
        )
        .await
        .unwrap();
        let unknown_group = search::evaluate(
            &c,
            media,
            fixture_indexer_id,
            &release(&format!("{stem}.REPACK-team"), tv),
            SearchContext::UserSearch,
            now,
        )
        .await
        .unwrap();
        assert!(
            unknown_group
                .reasons
                .contains(&"repack_group_mismatch".into())
        );
        c.execute(
            "UPDATE file_metadata SET release_group='TEAM',revision_json=NULL WHERE media_type=?",
            [domain],
        )
        .await
        .unwrap();
        let unknown = search::evaluate(
            &c,
            media,
            fixture_indexer_id,
            &release(&format!("{stem}.PROPER-team"), tv),
            SearchContext::UserSearch,
            now,
        )
        .await
        .unwrap();
        assert!(unknown.reasons.contains(&"revision_unknown".into()));
        c.execute("UPDATE file_metadata SET revision_json='{\"version\":1,\"real\":0,\"is_repack\":false}' WHERE media_type=?",[domain]).await.unwrap();
    }
    c.execute(
        "UPDATE library_settings SET series_type='anime' WHERE series_id=1",
        (),
    )
    .await
    .unwrap();
    let anime = search::evaluate(
        &c,
        MediaDomain::Tv,
        fixture_indexer_id,
        &release("Harbor.S01E01.1080p.WEB-DL.PROPER-team", true),
        SearchContext::UserSearch,
        now,
    )
    .await
    .unwrap();
    assert!(
        anime
            .reasons
            .contains(&"anime_revision_group_mismatch".into())
    );
    // Keep WEB-DL a standalone source token: the existing bounded quality grammar
    // does not split WEB-DL-TEAM. This case proves attached v3 and exact-case group policy.
    let anime = search::evaluate(
        &c,
        MediaDomain::Tv,
        fixture_indexer_id,
        &release("Harbor.S01E01v3.1080p.WEB-DL.x264-TEAM", true),
        SearchContext::UserSearch,
        now,
    )
    .await
    .unwrap();
    assert_eq!(
        anime.disposition,
        Disposition::Accept,
        "{:?}",
        anime.reasons
    );
    c.execute_batch("UPDATE library_settings SET series_type='standard' WHERE series_id=1; INSERT INTO episode_files(id,series_id,path)VALUES(2,1,'/fictional-tv/second.mkv'); INSERT INTO episodes(id,series_id,season,number,title,runtime,air_date_utc,episode_file_id)VALUES(2,1,1,2,'Second',45,'2020-01-01 00:00:00',2); INSERT INTO file_metadata(media_type,episode_file_id,quality_id,revision_json,release_group,date_added)VALUES('tv',2,3,'{\"version\":3,\"real\":0,\"is_repack\":false}','TEAM','2026-09-24T00:00:00Z');").await.unwrap();
    let multi = search::evaluate(
        &c,
        MediaDomain::Tv,
        fixture_indexer_id,
        &release("Harbor.S01E01E02.1080p.WEB-DL.PROPER-TEAM", true),
        SearchContext::UserSearch,
        now,
    )
    .await
    .unwrap();
    assert!(
        multi.reasons.contains(&"not_revision_upgrade".into()),
        "{:?}",
        multi.reasons
    );
    assert_eq!(
        multi.target,
        Some(ReleaseTarget::Tv {
            series_id: 1,
            episode_ids: vec![1, 2]
        })
    );
}

async fn selected_delay(base: &str, domain: &str, settings: serde_json::Value) {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(5))
        .build()
        .unwrap();
    let url = format!("{base}/api/v1/{domain}/delay-profiles");
    let old: serde_json::Value = serde_json::from_slice(
        &client
            .get(&url)
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap(),
    )
    .unwrap();
    let global = old["profiles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["is_global"] == true)
        .unwrap();
    let response = client.put(format!("{url}/{}",global["id"]))
        .header("content-type","application/json")
        .body(serde_json::json!({"revision":old["revision"],"profile":{"settings":settings,"tag_ids":[]}}).to_string())
        .send().await.unwrap();
    assert_eq!(response.status(), 200, "{}", response.text().await.unwrap());
}
#[tokio::test]
async fn selected_full_delay_uses_domain_revision_and_highest_allowed_quality() {
    let _serial = TERM_ADMISSION.lock().await;
    use serde_json::json;
    let scratch = Scratch(std::env::temp_dir().join(format!(
        "hrrdarr-full-delay-decisions-{}",
        uuid::Uuid::new_v4()
    )));
    std::fs::create_dir_all(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let c = db.connect().await.unwrap();
    let fixture_indexer_id = fixture_indexer(&c).await;
    c.execute_batch("INSERT INTO series(id,title,path)VALUES(1,'Harbor','/fictional-tv'); INSERT INTO seasons(series_id,number)VALUES(1,1); INSERT INTO episode_files(id,series_id,path)VALUES(1,1,'/fictional-tv/old.mkv'); INSERT INTO episodes(id,series_id,season,number,title,runtime,air_date_utc,episode_file_id)VALUES(1,1,1,1,'Pilot',45,'2020-01-01 00:00:00',1); INSERT INTO movie_metadata(id,title,year,runtime,digital_release)VALUES(1,'Harbor',2020,100,'2020-01-01 00:00:00'); INSERT INTO movies(id,metadata_id,path)VALUES(1,1,'/fictional-movie'); INSERT INTO movie_files(id,movie_id,path)VALUES(1,1,'/fictional-movie/old.mkv'); INSERT INTO file_metadata(media_type,episode_file_id,quality_id,revision_json,release_group,date_added)VALUES('tv',1,3,'{\"version\":1,\"real\":0,\"is_repack\":false}','TEAM','2026-09-24T00:00:00Z'); INSERT INTO file_metadata(media_type,movie_file_id,quality_id,revision_json,release_group,date_added)VALUES('movies',1,3,'{\"version\":1,\"real\":0,\"is_repack\":false}','TEAM','2026-09-24T00:00:00Z'); INSERT INTO quality_profiles VALUES(1,'tv','HD'),(2,'movies','HD'); INSERT INTO quality_profile_items(profile_id,media_type,quality_id,position,allowed)VALUES(1,'tv',3,0,1),(2,'movies',3,0,1); INSERT INTO quality_profile_policies(profile_id,media_type,upgrade_allowed,cutoff_quality_id,min_format_score,cutoff_format_score,min_upgrade_format_score,language_id)VALUES(1,'tv',1,3,0,100,1,NULL),(2,'movies',1,3,0,100,1,-1); INSERT INTO library_settings(media_type,series_id,quality_profile_id,series_type,use_scene_numbering)VALUES('tv',1,1,'standard',0); INSERT INTO library_settings(media_type,movie_id,quality_profile_id,minimum_availability)VALUES('movies',1,2,'released'); INSERT INTO release_delay_policies VALUES('tv',0,0,0),('movies',0,0,0); UPDATE quality_definitions SET min_size=0,max_size=NULL WHERE quality_id=3;").await.unwrap();
    for (id, domain) in [(1, "tv"), (2, "movies")] {
        let specs = json!([{"name":"Bonus","required":false,"negate":false,"condition":{"kind":"release_title","pattern":"BONUS"}}]);
        c.execute("INSERT INTO custom_formats(id,media_type,name,include_when_renaming,specifications_json)VALUES(?,?,'Bonus',0,?)",libsql::params![id,domain,specs.to_string()]).await.unwrap();
        c.execute(
            "INSERT INTO quality_profile_format_scores VALUES(?,?,?,10)",
            libsql::params![id, id, domain],
        )
        .await
        .unwrap();
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = hrrdarr::delay_profiles::router(db.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let now = chrono::DateTime::parse_from_rfc3339("2026-09-24T12:00:00Z")
        .unwrap()
        .timestamp();
    let settings = json!({"torrent_delay_minutes":60,"usenet_delay_minutes":60,"enable_torrent":true,"enable_usenet":true,"preferred_protocol":"torrent","bypass_if_highest_quality":false,"bypass_if_above_custom_format_score":false,"minimum_custom_format_score":10});
    for (media, tv, domain) in [
        (MediaDomain::Tv, true, "tv"),
        (MediaDomain::Movies, false, "movies"),
    ] {
        let stem = if tv { "Harbor.S01E01" } else { "Harbor.2020" };
        let proper = release(&format!("{stem}.1080p.WEB-DL.PROPER.BONUS-team"), tv);
        selected_delay(&base, domain, settings.clone()).await;
        let result = search::evaluate(
            &c,
            media,
            fixture_indexer_id,
            &proper,
            SearchContext::Rss,
            now,
        )
        .await
        .unwrap();
        assert_eq!(
            result.disposition,
            Disposition::Accept,
            "{domain}: {:?}",
            result.reasons
        );
        let mut nonpreferred = settings.clone();
        nonpreferred["preferred_protocol"] = json!("usenet");
        selected_delay(&base, domain, nonpreferred).await;
        assert_eq!(
            search::evaluate(
                &c,
                media,
                fixture_indexer_id,
                &proper,
                SearchContext::Rss,
                now
            )
            .await
            .unwrap()
            .disposition,
            Disposition::Delay
        );
        selected_delay(&base, domain, settings.clone()).await;
        c.execute("UPDATE revision_policies SET mode='do_not_prefer',revision=revision+1,locally_edited=1 WHERE media_type=?",[domain]).await.unwrap();
        // Both offers are legitimate CF upgrades. Only movie delay bypass lacks
        // TV's PreferAndUpgrade mode condition on the exact revision predicate.
        let result = search::evaluate(
            &c,
            media,
            fixture_indexer_id,
            &proper,
            SearchContext::Rss,
            now,
        )
        .await
        .unwrap();
        assert_eq!(
            result.disposition,
            if tv {
                Disposition::Delay
            } else {
                Disposition::Accept
            },
            "{domain}: {:?}",
            result.reasons
        );
        let mut disabled = settings.clone();
        disabled["enable_torrent"] = json!(false);
        disabled["preferred_protocol"] = json!("usenet");
        selected_delay(&base, domain, disabled).await;
        for context in [SearchContext::Rss, SearchContext::UserSearch] {
            let result = search::evaluate(&c, media, fixture_indexer_id, &proper, context, now)
                .await
                .unwrap();
            assert_eq!(result.disposition, Disposition::Reject);
            assert!(
                result
                    .reasons
                    .iter()
                    .any(|reason| reason == "protocol_disabled")
            );
        }
    }
    // File metadata deliberately restricts file deletion; remove its scratch facts
    // before resetting the fixture to missing files for highest-quality admission.
    c.execute_batch("UPDATE episodes SET episode_file_id=NULL;DELETE FROM file_metadata;DELETE FROM episode_files;DELETE FROM movie_files;UPDATE quality_profile_items SET position=1;INSERT INTO quality_profile_items(profile_id,media_type,quality_id,position,allowed)VALUES(1,'tv',5,0,1),(2,'movies',5,0,1);UPDATE quality_profile_policies SET cutoff_quality_id=5;UPDATE quality_definitions SET min_size=0,max_size=NULL WHERE quality_id=5;").await.unwrap();
    for (media, tv, domain) in [
        (MediaDomain::Tv, true, "tv"),
        (MediaDomain::Movies, false, "movies"),
    ] {
        let stem = if tv { "Harbor.S01E01" } else { "Harbor.2020" };
        let high = release(&format!("{stem}.1080p.WEB-DL"), tv);
        let low = release(&format!("{stem}.720p.WEB-DL"), tv);
        let mut highest = settings.clone();
        highest["bypass_if_highest_quality"] = json!(true);
        selected_delay(&base, domain, highest).await;
        assert_eq!(
            search::evaluate(
                &c,
                media,
                fixture_indexer_id,
                &high,
                SearchContext::Rss,
                now
            )
            .await
            .unwrap()
            .disposition,
            Disposition::Accept
        );
        assert_eq!(
            search::evaluate(&c, media, fixture_indexer_id, &low, SearchContext::Rss, now)
                .await
                .unwrap()
                .disposition,
            Disposition::Delay,
            "The configured cutoff is not the highest allowed quality"
        );
        c.execute(
            "UPDATE quality_profile_items SET allowed=0 WHERE media_type=? AND quality_id=3",
            [domain],
        )
        .await
        .unwrap();
        assert_eq!(
            search::evaluate(&c, media, fixture_indexer_id, &low, SearchContext::Rss, now)
                .await
                .unwrap()
                .disposition,
            Disposition::Accept,
            "Disabled higher leaves do not prevent highest-allowed bypass"
        );
        c.execute(
            "UPDATE quality_profile_items SET allowed=1 WHERE media_type=? AND quality_id=3",
            [domain],
        )
        .await
        .unwrap();
        let mut score = settings.clone();
        score["bypass_if_above_custom_format_score"] = json!(true);
        selected_delay(&base, domain, score).await;
        let bonus = release(&format!("{stem}.1080p.WEB-DL.BONUS"), tv);
        assert_eq!(
            search::evaluate(
                &c,
                media,
                fixture_indexer_id,
                &bonus,
                SearchContext::Rss,
                now
            )
            .await
            .unwrap()
            .disposition,
            Disposition::Accept,
            "Exact configured CF threshold bypasses"
        );
        assert_eq!(
            search::evaluate(
                &c,
                media,
                fixture_indexer_id,
                &high,
                SearchContext::Rss,
                now
            )
            .await
            .unwrap()
            .disposition,
            Disposition::Delay
        );
    }
    server.abort();
    let _ = server.await;
}

async fn fixture_indexer(c: &libsql::Connection) -> uuid::Uuid {
    let id = uuid::Uuid::new_v4();
    c.execute("INSERT INTO providers(id,implementation,name,enabled,priority,revision,settings_version,endpoint)VALUES(?,'torznab','Decision fixture',1,1,1,1,'http://fixture.invalid')", [id.to_string()]).await.unwrap();
    for media in ["tv", "movies"] {
        c.execute("INSERT INTO provider_scopes(provider_id,implementation,media_type,categories,anime_categories,anime_standard_format_search,remove_year)VALUES(?,'torznab',?,'[2000,5000]','[]',?,?)", libsql::params![id.to_string(),media,(media=="tv").then_some(0),(media=="movies").then_some(0)]).await.unwrap();
    }
    id
}

async fn restriction_save(
    base: &str,
    media: &str,
    id: Option<i64>,
    profile: serde_json::Value,
) -> i64 {
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .unwrap();
    let url = format!("{base}/api/v1/{media}/release-profiles");
    let old: serde_json::Value = serde_json::from_slice(
        &client
            .get(&url)
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap(),
    )
    .unwrap();
    let request = if let Some(id) = id {
        client.put(format!("{url}/{id}"))
    } else {
        client.post(url)
    };
    let response = request
        .header("content-type", "application/json")
        .body(serde_json::json!({"revision":old["revision"],"profile":profile}).to_string())
        .send()
        .await
        .unwrap();
    let status = response.status();
    let body: serde_json::Value = serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
    assert_eq!(
        status.as_u16(),
        if id.is_some() { 200 } else { 201 },
        "{body}"
    );
    id.unwrap_or_else(|| {
        body["profiles"].as_array().unwrap().last().unwrap()["id"]
            .as_i64()
            .unwrap()
    })
}
fn restriction_profile(tv: bool) -> serde_json::Value {
    let mut p = serde_json::json!({"name":"Admission","enabled":true,"required":["WEB","absent"],"ignored":[],"tag_ids":[],"indexers":[]});
    if tv {
        p["excluded_tag_ids"] = serde_json::json!([]);
        p["air_date_restriction"] = serde_json::json!(false);
        p["air_date_grace_period_days"] = serde_json::json!(0);
        p["allow_season_pack_without_all_episodes_aired"] = serde_json::json!(false);
    }
    p
}
#[tokio::test]
async fn applicable_release_restrictions_and_precise_tv_time_rules() {
    let _serial = TERM_ADMISSION.lock().await;
    use serde_json::json;
    let scratch = Scratch(
        std::env::temp_dir().join(format!("hrrdarr-restrictions-{}", uuid::Uuid::new_v4())),
    );
    std::fs::create_dir_all(&scratch.0).unwrap();
    let db = Arc::new(Database::open_local(scratch.0.join("db")).await.unwrap());
    let c = db.connect().await.unwrap();
    let indexer = fixture_indexer(&c).await;
    let other_indexer = fixture_indexer(&c).await;
    c.execute_batch("INSERT INTO series(id,title,path)VALUES(1,'Harbor','/fictional-tv'); INSERT INTO seasons(series_id,number)VALUES(1,1); INSERT INTO episodes(id,series_id,season,number,title,runtime,air_date_utc)VALUES(1,1,1,1,'Pilot',45,'2026-09-24T12:00:00Z'); INSERT INTO movie_metadata(id,title,year,runtime,digital_release)VALUES(1,'Harbor',2026,100,'2020-01-01T00:00:00Z'); INSERT INTO movies(id,metadata_id,path)VALUES(1,1,'/fictional-movie'); INSERT INTO quality_profiles VALUES(1,'tv','HD'),(2,'movies','HD'); INSERT INTO quality_profile_items(profile_id,media_type,quality_id,position,allowed)VALUES(1,'tv',3,0,1),(2,'movies',3,0,1); INSERT INTO quality_profile_policies(profile_id,media_type,upgrade_allowed,cutoff_quality_id,min_format_score,cutoff_format_score,min_upgrade_format_score,language_id)VALUES(1,'tv',1,3,0,0,1,NULL),(2,'movies',1,3,0,0,1,-1); INSERT INTO library_settings(media_type,series_id,quality_profile_id,series_type,use_scene_numbering)VALUES('tv',1,1,'standard',0); INSERT INTO library_settings(media_type,movie_id,quality_profile_id,minimum_availability)VALUES('movies',1,2,'released'); INSERT INTO release_delay_policies VALUES('tv',0,0,0),('movies',0,0,0); UPDATE quality_definitions SET min_size=0,max_size=NULL WHERE quality_id=3; INSERT INTO tags(id,media_type,label)VALUES(1,'tv','included'),(2,'movies','included'),(3,'tv','excluded');").await.unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = hrrdarr::release_profiles::router(db.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let now = chrono::DateTime::parse_from_rfc3339("2026-09-24T12:00:00Z")
        .unwrap()
        .timestamp();

    // Empty catalogs still require the default full-season window; explicit
    // multi-episode numbering does not acquire the full-season-only restriction.
    c.execute("INSERT INTO episodes(id,series_id,season,number,title,runtime,air_date_utc)VALUES(2,1,1,2,'Second',45,'2026-09-25T12:00:00.001Z')",()).await.unwrap();
    let empty_pack = release("Harbor.S01.1080p.WEB-DL", true);
    assert_eq!(
        search::evaluate(
            &c,
            MediaDomain::Tv,
            indexer,
            &empty_pack,
            SearchContext::UserSearch,
            now
        )
        .await
        .unwrap()
        .reasons,
        vec!["season_pack_not_aired"]
    );
    let explicit = release("Harbor.S01E01E02.1080p.WEB-DL", true);
    assert_eq!(
        search::evaluate(
            &c,
            MediaDomain::Tv,
            indexer,
            &explicit,
            SearchContext::UserSearch,
            now
        )
        .await
        .unwrap()
        .disposition,
        Disposition::Accept
    );
    // Native add/refresh stores canonical naive UTC (no offset). Those values are
    // known instants: aired ones must not trip the window, unaired ones still must.
    c.execute("UPDATE episodes SET air_date_utc='2026-09-23 12:00:00'", ())
        .await
        .unwrap();
    let reasons = search::evaluate(
        &c,
        MediaDomain::Tv,
        indexer,
        &empty_pack,
        SearchContext::UserSearch,
        now,
    )
    .await
    .unwrap()
    .reasons;
    assert!(
        !reasons.iter().any(|r| r == "season_pack_not_aired"),
        "{reasons:?}"
    );
    c.execute(
        "UPDATE episodes SET air_date_utc='2026-09-25 12:00:00.001' WHERE id=2",
        (),
    )
    .await
    .unwrap();
    assert_eq!(
        search::evaluate(
            &c,
            MediaDomain::Tv,
            indexer,
            &empty_pack,
            SearchContext::UserSearch,
            now
        )
        .await
        .unwrap()
        .reasons,
        vec!["season_pack_not_aired"]
    );
    c.execute(
        "UPDATE episodes SET air_date_utc='2026-09-24T12:00:00Z'",
        (),
    )
    .await
    .unwrap();
    for (media, d, tv, tag) in [
        (MediaDomain::Tv, "tv", true, 1),
        (MediaDomain::Movies, "movies", false, 2),
    ] {
        let item = release(
            if tv {
                "Harbor.S01E01.1080p.WEB-DL"
            } else {
                "Harbor.2026.1080p.WEB-DL"
            },
            tv,
        );
        let first = restriction_profile(tv);
        restriction_save(&base, d, None, first).await;
        let mut second = restriction_profile(tv);
        second["required"] = json!(["NEVER"]);
        second["indexers"] = json!([{"kind":"provider","id":indexer}]);
        let id = restriction_save(&base, d, None, second.clone()).await;
        for context in [SearchContext::Rss, SearchContext::UserSearch] {
            let rejected = search::evaluate(&c, media, indexer, &item, context, now)
                .await
                .unwrap();
            assert_eq!(rejected.reasons, vec!["release_required_term_missing"]);
            assert_eq!(
                search::evaluate(&c, media, other_indexer, &item, context, now)
                    .await
                    .unwrap()
                    .disposition,
                Disposition::Accept
            );
        }
        second["required"] = json!(["Harbor"]);
        second["ignored"] = json!(["/WEB/"]);
        restriction_save(&base, d, Some(id), second.clone()).await;
        assert_eq!(
            search::evaluate(&c, media, indexer, &item, SearchContext::UserSearch, now)
                .await
                .unwrap()
                .reasons,
            vec!["release_ignored_term"]
        );
        second["tag_ids"] = json!([tag]);
        restriction_save(&base, d, Some(id), second.clone()).await;
        assert_eq!(
            search::evaluate(&c, media, indexer, &item, SearchContext::UserSearch, now)
                .await
                .unwrap()
                .disposition,
            Disposition::Accept
        );
        let (table, owner) = if tv {
            ("series_tags", "series_id")
        } else {
            ("movie_tags", "movie_id")
        };
        c.execute(
            &format!("INSERT INTO {table}({owner},tag_id)VALUES(1,?)"),
            [tag],
        )
        .await
        .unwrap();
        assert_eq!(
            search::evaluate(&c, media, indexer, &item, SearchContext::UserSearch, now)
                .await
                .unwrap()
                .reasons,
            vec!["release_ignored_term"]
        );
        if tv {
            second["excluded_tag_ids"] = json!([3]);
            restriction_save(&base, d, Some(id), second.clone()).await;
            c.execute("INSERT INTO series_tags(series_id,tag_id)VALUES(1,3)", ())
                .await
                .unwrap();
            assert_eq!(
                search::evaluate(&c, media, indexer, &item, SearchContext::UserSearch, now)
                    .await
                    .unwrap()
                    .disposition,
                Disposition::Accept
            );
        }
        second["enabled"] = json!(false);
        restriction_save(&base, d, Some(id), second).await;
        assert_eq!(
            search::evaluate(&c, media, indexer, &item, SearchContext::UserSearch, now)
                .await
                .unwrap()
                .disposition,
            Disposition::Accept
        );
    }
    // Publication compares exact UTC instants, not local midnight or truncated seconds.
    let mut policy = restriction_profile(true);
    policy["air_date_restriction"] = json!(true);
    let id = restriction_save(&base, "tv", None, policy.clone()).await;
    let mut item = release("Harbor.S01E01.1080p.WEB-DL", true);
    item.metadata.published_at = "2026-09-24T12:00:00Z".into();
    for (date, denied) in [
        ("2026-09-24T11:59:59Z", false),
        ("2026-09-24T12:00:00Z", false),
        ("2026-09-24T12:00:00.500Z", true),
        ("2026-09-24", true),
        // Offset-less canonical storage form (history::canonical_timestamp) is UTC
        // by contract, as library.rs's julianday() aggregates already assume;
        // only date-only values are unknown.
        ("2026-09-24 12:00:00", false),
        ("2026-09-24 12:00:00.5", true),
    ] {
        c.execute("UPDATE episodes SET air_date_utc=?", [date])
            .await
            .unwrap();
        for context in [SearchContext::Rss, SearchContext::UserSearch] {
            assert_eq!(
                search::evaluate(&c, MediaDomain::Tv, indexer, &item, context, now)
                    .await
                    .unwrap()
                    .reasons,
                if denied {
                    vec!["release_before_air_date"]
                } else {
                    vec![]
                },
                "{date}"
            );
        }
    }
    c.execute(
        "UPDATE episodes SET air_date_utc='2026-09-24T12:00:00.500Z'",
        (),
    )
    .await
    .unwrap();
    item.metadata.published_at = "2026-09-24T12:00:00.500Z".into();
    assert_eq!(
        search::evaluate(&c, MediaDomain::Tv, indexer, &item, SearchContext::Rss, now)
            .await
            .unwrap()
            .disposition,
        Disposition::Accept
    );
    policy["air_date_grace_period_days"] = json!(-1);
    restriction_save(&base, "tv", Some(id), policy.clone()).await;
    c.execute(
        "UPDATE episodes SET air_date_utc='2026-09-25T12:00:00.500Z'",
        (),
    )
    .await
    .unwrap();
    assert_eq!(
        search::evaluate(&c, MediaDomain::Tv, indexer, &item, SearchContext::Rss, now)
            .await
            .unwrap()
            .disposition,
        Disposition::Accept
    );

    for grace in [i32::MIN, i32::MAX] {
        policy["air_date_grace_period_days"] = json!(grace);
        restriction_save(&base, "tv", Some(id), policy.clone()).await;
        assert_eq!(
            search::evaluate(&c, MediaDomain::Tv, indexer, &item, SearchContext::Rss, now)
                .await
                .unwrap_err()
                .0,
            "release_profile_time_overflow"
        );
    }
    policy["air_date_grace_period_days"] = json!(-1);
    restriction_save(&base, "tv", Some(id), policy.clone()).await;
    let mut stricter = policy.clone();
    stricter["air_date_grace_period_days"] = json!(0);
    let stricter_id = restriction_save(&base, "tv", None, stricter.clone()).await;
    assert_eq!(
        search::evaluate(&c, MediaDomain::Tv, indexer, &item, SearchContext::Rss, now)
            .await
            .unwrap()
            .reasons,
        vec!["release_before_air_date"]
    );
    stricter["air_date_restriction"] = json!(false);
    stricter["air_date_grace_period_days"] = json!(i32::MAX);
    restriction_save(&base, "tv", Some(stricter_id), stricter.clone()).await;
    assert_eq!(
        search::evaluate(&c, MediaDomain::Tv, indexer, &item, SearchContext::Rss, now)
            .await
            .unwrap()
            .disposition,
        Disposition::Accept
    );
    policy["air_date_restriction"] = json!(false);
    restriction_save(&base, "tv", Some(id), policy.clone()).await;
    let pack = release("Harbor.S01.1080p.WEB-DL", true);
    for (date, denied) in [
        ("2026-09-25T11:59:59Z", false),
        ("2026-09-25T12:00:00Z", false),
        ("2026-09-25T12:00:00.001Z", true),
        ("2026-09-25", true),
    ] {
        c.execute("UPDATE episodes SET air_date_utc=?", [date])
            .await
            .unwrap();
        assert_eq!(
            search::evaluate(
                &c,
                MediaDomain::Tv,
                indexer,
                &pack,
                SearchContext::UserSearch,
                now
            )
            .await
            .unwrap()
            .reasons,
            if denied {
                vec!["season_pack_not_aired"]
            } else {
                vec![]
            },
            "{date}"
        );
    }
    // Every applicable profile must allow the pack: even an unrelated term-only
    // global profile supplies the default false flag. Update all active profiles.
    let rows = c
        .query(
            "SELECT id FROM release_profiles WHERE media_type='tv' AND enabled=1",
            (),
        )
        .await
        .unwrap();
    let mut rows = rows;
    let mut ids = Vec::new();
    while let Some(row) = rows.next().await.unwrap() {
        ids.push(row.get::<i64>(0).unwrap());
    }
    drop(rows);
    policy["allow_season_pack_without_all_episodes_aired"] = json!(true);
    for active in ids {
        restriction_save(&base, "tv", Some(active), policy.clone()).await;
    }
    assert_eq!(
        search::evaluate(
            &c,
            MediaDomain::Tv,
            indexer,
            &pack,
            SearchContext::UserSearch,
            now
        )
        .await
        .unwrap()
        .disposition,
        Disposition::Accept
    );
    policy["air_date_restriction"] = json!(true);
    policy["air_date_grace_period_days"] = json!(0);
    restriction_save(&base, "tv", Some(id), policy).await;
    assert_eq!(
        search::evaluate(
            &c,
            MediaDomain::Tv,
            indexer,
            &pack,
            SearchContext::UserSearch,
            now
        )
        .await
        .unwrap()
        .reasons,
        vec!["release_before_air_date"]
    );
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn tv_numbering_corpus_keeps_scene_identity_pack_policy_and_movie_ownership_separate() {
    let _permit = TERM_ADMISSION.lock().await;
    let scratch = Scratch(
        std::env::temp_dir().join(format!("hrrdarr-tv-decisions-{}", uuid::Uuid::new_v4())),
    );
    std::fs::create_dir(&scratch.0).unwrap();
    let path = scratch.0.join("library");
    let db = Database::open_local(&path).await.unwrap();
    let c = db.connect().await.unwrap();
    let indexer = fixture_indexer(&c).await;
    c.execute_batch(r#"
        INSERT INTO series(id,tvdb_id,title,path) VALUES
            (1,101,'Harbor','/tv/harbor'),(2,102,'Lighthouse','/tv/light'),
            (3,103,'Quasar','/tv/quasar'),(4,104,'Bulletin','/tv/news');
        INSERT INTO seasons(series_id,number,monitored) VALUES
            (1,1,0),(2,0,1),(2,1,1),(3,1,1),(4,0,1),(4,1,1);
        INSERT INTO episodes(id,series_id,season,number,title,runtime,monitored) VALUES
            (1,1,1,1,'Pilot',45,1),(2,1,1,2,'Second',45,0),
            (21,2,1,1,'First',45,1),(22,2,1,2,'Second',45,1),(23,2,0,1,'Special',45,1),
            (31,3,1,1,'First',45,1),(32,3,1,2,'Second',45,1),
            (41,4,1,1,'News',45,1),(42,4,0,1,'Extra',45,1),(43,4,0,2,'Anniversary',45,1);
        UPDATE episodes SET air_date='2026-01-01',air_date_utc='2026-01-01 12:00:00';
        UPDATE episodes SET air_date='2026-01-02',air_date_utc='2026-01-02 12:00:00' WHERE id=43;
        UPDATE episodes SET scene_season_number=6,scene_episode_number=number+6 WHERE id IN (21,22);
        UPDATE episodes SET scene_season_number=0,scene_episode_number=4 WHERE id=23;
        UPDATE episodes SET absolute_episode_number=51,scene_absolute_episode_number=99 WHERE id=31;
        UPDATE episodes SET absolute_episode_number=99 WHERE id=32;
        INSERT INTO movie_metadata(id,tmdb_id,title,year,runtime,digital_release) VALUES(1,101,'Harbor',2026,90,'2026-01-01 00:00:00');
        INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'/movies/harbor');
        INSERT INTO movie_alternative_titles(metadata_id,title) VALUES(1,'Port');
        INSERT INTO quality_profiles VALUES(1,'tv','HD'),(2,'movies','HD');
        INSERT INTO quality_profile_items(profile_id,media_type,quality_id,position,allowed)
            VALUES(1,'tv',3,0,1),(2,'movies',3,0,1);
        INSERT INTO quality_profile_policies(profile_id,media_type,upgrade_allowed,cutoff_quality_id,min_format_score,cutoff_format_score,min_upgrade_format_score,language_id)
            VALUES(1,'tv',1,3,0,0,1,NULL),(2,'movies',1,3,0,0,1,-1);
        INSERT INTO library_settings(media_type,series_id,quality_profile_id,series_type,use_scene_numbering) VALUES
            ('tv',1,1,'standard',0),('tv',2,1,'standard',1),('tv',3,1,'anime',1),('tv',4,1,'daily',0);
        INSERT INTO library_settings(media_type,movie_id,quality_profile_id,minimum_availability) VALUES('movies',1,2,'released');
        INSERT INTO release_delay_policies VALUES('tv',0,0,0),('movies',0,0,0);
        INSERT INTO custom_formats(id,media_type,name,include_when_renaming,specifications_json) VALUES
            (1,'tv','Episode',0,'[{"name":"Single","required":false,"negate":false,"condition":{"kind":"release_type","value":1}}]'),
            (2,'tv','Multi',0,'[{"name":"Range","required":false,"negate":false,"condition":{"kind":"release_type","value":2}}]'),
            (3,'tv','Season',0,'[{"name":"Pack","required":false,"negate":false,"condition":{"kind":"release_type","value":3}}]');
        INSERT INTO quality_profile_format_scores VALUES(1,1,'tv',11),(1,2,'tv',22),(1,3,'tv',33);
    "#).await.unwrap();
    const NOW: i64 = 1_790_253_000;
    let decide = async |stem: &str, tvdb: Option<u32>, context: SearchContext| {
        let mut item = release(&format!("{stem}.1080p.WEB-DL"), true);
        let indexer::ReleaseIdentifiers::Tv { tvdb_id, .. } = &mut item.facts.identifiers else {
            panic!("TV fixture")
        };
        *tvdb_id = tvdb;
        search::evaluate(&c, MediaDomain::Tv, indexer, &item, context, NOW)
            .await
            .unwrap()
    };
    for context in [SearchContext::Rss, SearchContext::UserSearch] {
        // The pilot overrides an unmonitored season. A pack still includes every member.
        for (stem, tvdb, series, ids, score) in [
            ("Harbor.S01E01", None, 1, vec![1], 11),
            ("Port.S01E01", Some(101), 1, vec![1], 11),
            ("Harbor.S01", None, 1, vec![1, 2], 33),
            ("Lighthouse.S06E07", None, 2, vec![21], 11),
            ("Lighthouse.S06E07-E08", None, 2, vec![21, 22], 22),
            ("Lighthouse.S06.Complete", None, 2, vec![21, 22], 33),
            ("Lighthouse.S00E04", None, 2, vec![23], 11),
            ("Lighthouse.S00", None, 2, vec![23], 33),
            ("Quasar - 099", None, 3, vec![31], 11),
            ("Bulletin.2026.01.01", None, 4, vec![41], 11),
            ("Bulletin.2026-01-02", None, 4, vec![43], 11),
        ] {
            let result = decide(stem, tvdb, context).await;
            assert_eq!(
                result.target,
                Some(ReleaseTarget::Tv {
                    series_id: series,
                    episode_ids: ids
                }),
                "{stem} {result:?}"
            );
            assert_eq!(
                result.custom_formats.as_ref().unwrap().score,
                score,
                "{stem}"
            );
            if series == 1 && score == 33 && context == SearchContext::Rss {
                assert_eq!(result.reasons, ["not_monitored"]);
                assert_eq!(result.disposition, Disposition::Reject);
            } else {
                assert_eq!(result.disposition, Disposition::Accept, "{stem} {result:?}");
                assert!(result.reasons.is_empty());
            }
        }
        for (stem, tvdb) in [
            ("Port.S01E01", None),
            ("Harbor.S01E01", Some(999)),
            ("Lighthouse.S01E01", None),
            ("Lighthouse.S06E07-E09", None),
        ] {
            let rejected = decide(stem, tvdb, context).await;
            assert_eq!(rejected.reasons, ["no_library_match"], "{stem}");
            assert!(rejected.target.is_none());
        }
    }
    c.execute("UPDATE series SET monitored=0 WHERE id=1", ())
        .await
        .unwrap();
    assert_eq!(
        decide("Harbor.S01E01", None, SearchContext::Rss)
            .await
            .reasons,
        ["not_monitored"]
    );
    assert_eq!(
        decide("Harbor.S01E01", None, SearchContext::UserSearch)
            .await
            .disposition,
        Disposition::Accept
    );
    c.execute("UPDATE series SET monitored=1 WHERE id=1", ())
        .await
        .unwrap();
    // A unique scene-absolute match wins over a different plain match, but it
    // must never authorize a release once the mapping has become unverified.
    c.execute_batch(
        "UPDATE episodes SET unverified_scene_numbering=1 WHERE id IN (21,31);
        UPDATE episodes SET scene_episode_number=NULL WHERE id=23;",
    )
    .await
    .unwrap();
    for context in [SearchContext::Rss, SearchContext::UserSearch] {
        for (stem, reason) in [
            ("Quasar - 099", "scene_mapping_unverified"),
            ("Lighthouse.S06E07", "scene_mapping_unverified"),
            ("Lighthouse.S06", "scene_mapping_unverified"),
            ("Lighthouse.S00", "scene_mapping_incomplete"),
        ] {
            let result = decide(stem, None, context).await;
            assert_eq!(result.disposition, Disposition::Reject, "{stem} {result:?}");
            assert_eq!(result.reasons, [reason], "{stem}");
            assert!(result.target.is_none());
        }
        // The unverified scene override is irrelevant when the plain number resolves.
        assert_eq!(
            decide("Quasar - 051", None, context).await.target,
            Some(ReleaseTarget::Tv {
                series_id: 3,
                episode_ids: vec![31]
            })
        );
    }
    // One coordinate naming two episodes cannot authorize a single-episode receipt.
    // Episode 21 is also unverified. The duplicated coordinate takes precedence
    // in both this decision and scene_numbered_import_requires_one_verified_mapping.
    c.execute("UPDATE episodes SET scene_episode_number=7 WHERE id=22", ())
        .await
        .unwrap();
    let ambiguous = decide("Lighthouse.S06E07", None, SearchContext::Rss).await;
    assert_eq!(ambiguous.reasons, ["ambiguous_scene_number"]);
    assert!(ambiguous.target.is_none());
    // The same collision survives verification and cannot identify the members
    // of a season pack just because its title omits individual episode numbers.
    c.execute(
        "UPDATE episodes SET unverified_scene_numbering=0 WHERE id=21",
        (),
    )
    .await
    .unwrap();
    for context in [SearchContext::Rss, SearchContext::UserSearch] {
        let pack = decide("Lighthouse.S06.Complete", None, context).await;
        assert_eq!(pack.reasons, ["ambiguous_scene_number"], "{pack:?}");
        assert_eq!(pack.disposition, Disposition::Reject);
        assert!(pack.target.is_none());
    }
    // A rejected coordinate is still a plausible identity. A TVDb ID can
    // distinguish the second series, but its title alone must not do so.
    c.execute_batch(
        "INSERT INTO series(id,tvdb_id,title,path) VALUES(5,105,'Lighthouse','/tv/light2');
         INSERT INTO seasons(series_id,number) VALUES(5,6);
         INSERT INTO episodes(id,series_id,season,number,title,runtime,air_date_utc)
            VALUES(51,5,6,7,'Another show',45,'2026-01-01 12:00:00');
         INSERT INTO library_settings(media_type,series_id,quality_profile_id,series_type,use_scene_numbering)
            VALUES('tv',5,1,'standard',0);"
    ).await.unwrap();
    for context in [SearchContext::Rss, SearchContext::UserSearch] {
        let by_title = decide("Lighthouse.S06E07", None, context).await;
        assert_eq!(by_title.reasons, ["ambiguous_library_match"]);
        assert!(by_title.target.is_none());
        let identified = decide("Lighthouse.S06E07", Some(105), context).await;
        assert_eq!(
            identified.target,
            Some(ReleaseTarget::Tv {
                series_id: 5,
                episode_ids: vec![51]
            })
        );
        assert_eq!(
            identified.disposition,
            Disposition::Accept,
            "{identified:?}"
        );
    }
    c.execute_batch(
        r#"UPDATE episodes SET monitored=1 WHERE id=2;
        INSERT INTO episode_files(id,series_id,path) VALUES(1,1,'/tv/harbor/old.mkv');
        UPDATE episodes SET episode_file_id=1 WHERE id=1;
        INSERT INTO file_metadata(media_type,episode_file_id,quality_id,revision_json,date_added)
            VALUES('tv',1,3,'{"version":1,"real":0,"is_repack":false}','2026-09-24T00:00:00Z');"#,
    )
    .await
    .unwrap();
    let pack = decide("Harbor.S01", None, SearchContext::Rss).await;
    assert_eq!(
        pack.target,
        Some(ReleaseTarget::Tv {
            series_id: 1,
            episode_ids: vec![1, 2]
        })
    );
    assert_eq!(pack.reasons, ["cutoff_met"]);
    assert_eq!(pack.disposition, Disposition::Reject);
    drop(c);
    drop(db);
    let db = Database::open_local(&path).await.unwrap();
    let c = db.connect().await.unwrap();
    let movie = search::evaluate(
        &c,
        MediaDomain::Movies,
        indexer,
        &release("Port.2026.1080p.WEB-DL", false),
        SearchContext::Rss,
        NOW,
    )
    .await
    .unwrap();
    assert_eq!(movie.target, Some(ReleaseTarget::Movies { movie_id: 1 }));
    assert_eq!(movie.disposition, Disposition::Accept, "{movie:?}");
    assert_eq!(movie.custom_formats.unwrap().score, 0);
    let mut rows = c
        .query("SELECT id,episode_file_id FROM episodes ORDER BY id", ())
        .await
        .unwrap();
    let mut count = 0;
    while let Some(row) = rows.next().await.unwrap() {
        let id = row.get::<i64>(0).unwrap();
        assert_eq!(row.get::<Option<i64>>(1).unwrap(), (id == 1).then_some(1));
        count += 1;
    }
    assert_eq!(count, 11);
    assert_eq!(
        c.query("SELECT count(*) FROM movie_files", ())
            .await
            .unwrap()
            .next()
            .await
            .unwrap()
            .unwrap()
            .get::<i64>(0)
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn tv_scene_aliases_and_extended_tokens_drive_release_decisions() {
    let _serial = TERM_ADMISSION.lock().await;
    let scratch = Scratch(
        std::env::temp_dir().join(format!("hrrdarr-scene-alias-dec-{}", uuid::Uuid::new_v4())),
    );
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Database::open_local(scratch.0.join("test.db"))
        .await
        .unwrap();
    let c = db.connect().await.unwrap();
    let provider = fixture_indexer(&c).await;
    c.execute_batch(
        "UPDATE quality_definitions SET min_size=0;
         INSERT INTO quality_profiles VALUES(1,'tv','UHD'),(2,'movies','French UHD');
         INSERT INTO quality_profile_items(profile_id,media_type,quality_id,position,allowed) VALUES
            (1,'tv',3,0,1),(1,'tv',18,1,1),
            (2,'movies',3,0,1),(2,'movies',19,1,1);
         INSERT INTO quality_profile_policies(profile_id,media_type,upgrade_allowed,cutoff_quality_id,min_format_score,cutoff_format_score,min_upgrade_format_score,language_id) VALUES
            (1,'tv',1,18,0,0,1,NULL),
            (2,'movies',1,19,0,0,1,2);
         INSERT INTO series(id,tvdb_id,title,path) VALUES
            (1,101,'Harbor','/synthetic/harbor'),
            (2,102,'Beacon','/synthetic/beacon');
         INSERT INTO seasons(series_id,number) VALUES(1,1),(1,2),(2,2);
         INSERT INTO episodes(id,series_id,season,number,title,runtime,air_date_utc) VALUES
            (1,1,1,1,'S1E1',45,'2020-01-01 00:00:00'),
            (2,1,1,2,'S1E2',45,'2020-01-08 00:00:00'),
            (4,1,2,1,'Harbor S2E1',45,'2020-02-01 00:00:00'),
            (3,2,2,1,'Beacon S2E1',45,'2020-02-01 00:00:00');
         INSERT INTO library_settings(media_type,series_id,quality_profile_id,series_type,use_scene_numbering) VALUES
            ('tv',1,1,'standard',0),('tv',2,1,'standard',0);
         INSERT INTO series_scene_aliases(series_id,alias,normalized_alias,scene_season,source) VALUES
            (1,'The Harbour','theharbour',-1,'xem'),
            (1,'Shared Title','sharedtitle',1,'xem'),
            (2,'Shared Title','sharedtitle',2,'xem'),
            (1,'Colliding Alias','collidingalias',-1,'xem'),
            (2,'Colliding Alias','collidingalias',-1,'xem');
         INSERT INTO movie_metadata(id,tmdb_id,title,year,runtime,digital_release)
            VALUES(1,201,'Harbor',2026,100,'2020-01-01 00:00:00');
         INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'/synthetic/movie');
         INSERT INTO library_settings(media_type,movie_id,quality_profile_id,minimum_availability)
            VALUES('movies',1,2,'released');
         INSERT INTO release_delay_policies VALUES('tv',0,0,0),('movies',0,0,0);",
    )
    .await
    .unwrap();

    const NOW: i64 = 1_790_253_000;
    // Global TV scene alias + Complete Season pack + extended codec/language tokens.
    let pack = search::evaluate(
        &c,
        MediaDomain::Tv,
        provider,
        &release(
            "The.Harbour.Complete.Season.1.2160p.UHD.WEB-DL.H.265.EAC3.VOSTFR-GRP",
            true,
        ),
        SearchContext::Rss,
        NOW,
    )
    .await
    .unwrap();
    assert_eq!(pack.disposition, Disposition::Accept, "{pack:?}");
    assert_eq!(
        pack.target,
        Some(ReleaseTarget::Tv {
            series_id: 1,
            episode_ids: vec![1, 2]
        })
    );
    let parsed_pack = pack.parsed.unwrap();
    assert_eq!(parsed_pack.quality_name.as_deref(), Some("WEBDL-2160p"));
    assert_eq!(parsed_pack.video_codec.as_deref(), Some("H.265"));
    assert_eq!(parsed_pack.audio_codec.as_deref(), Some("EAC3"));
    assert_eq!(parsed_pack.languages, vec!["French"]);

    // Season-scoped scene alias disambiguates between Series 1 (season 1) and Series 2 (season 2).
    let s1 = search::evaluate(
        &c,
        MediaDomain::Tv,
        provider,
        &release("Shared.Title.S01E01.1080p.WEB-DL", true),
        SearchContext::UserSearch,
        NOW,
    )
    .await
    .unwrap();
    assert_eq!(
        s1.target,
        Some(ReleaseTarget::Tv {
            series_id: 1,
            episode_ids: vec![1]
        }),
        "{s1:?}"
    );
    let s2 = search::evaluate(
        &c,
        MediaDomain::Tv,
        provider,
        &release("Shared.Title.S02E01.1080p.WEB-DL", true),
        SearchContext::UserSearch,
        NOW,
    )
    .await
    .unwrap();
    assert_eq!(
        s2.target,
        Some(ReleaseTarget::Tv {
            series_id: 2,
            episode_ids: vec![3]
        }),
        "{s2:?}"
    );

    // Unscoped alias shared by two series stays cleanly ambiguous rather than guessing.
    let ambig = search::evaluate(
        &c,
        MediaDomain::Tv,
        provider,
        &release("Colliding.Alias.S02E01.1080p.WEB-DL", true),
        SearchContext::Rss,
        NOW,
    )
    .await
    .unwrap();
    assert_eq!(ambig.disposition, Disposition::Reject);
    assert_eq!(ambig.reasons, ["ambiguous_library_match"]);

    // Movie requiring French language accepts TRUEFRENCH parsed purely from release title
    // alongside UHD BluRay 2160p + Criterion Collection edition + x265 + TrueHD Atmos,
    // while rejecting an English-only release.
    let french_movie = search::evaluate(
        &c,
        MediaDomain::Movies,
        provider,
        &release(
            "Harbor.2026.Criterion.Collection.2160p.UHD.BluRay.x265.TrueHD.Atmos.TRUEFRENCH-GRP",
            false,
        ),
        SearchContext::Rss,
        NOW,
    )
    .await
    .unwrap();
    assert_eq!(
        french_movie.disposition,
        Disposition::Accept,
        "{french_movie:?}"
    );
    assert_eq!(
        french_movie.target,
        Some(ReleaseTarget::Movies { movie_id: 1 })
    );
    let parsed_mv = french_movie.parsed.unwrap();
    assert_eq!(parsed_mv.edition.as_deref(), Some("Criterion Collection"));
    assert_eq!(parsed_mv.quality_name.as_deref(), Some("Bluray-2160p"));
    assert_eq!(parsed_mv.video_codec.as_deref(), Some("x265"));
    assert_eq!(parsed_mv.audio_codec.as_deref(), Some("TrueHD Atmos"));
    assert_eq!(parsed_mv.languages, vec!["French"]);

    let english_only = search::evaluate(
        &c,
        MediaDomain::Movies,
        provider,
        &release("Harbor.2026.2160p.UHD.BluRay.x265.ENGLISH-GRP", false),
        SearchContext::Rss,
        NOW,
    )
    .await
    .unwrap();
    assert_eq!(english_only.disposition, Disposition::Reject);
    assert!(
        english_only
            .reasons
            .iter()
            .any(|r| r == "language_not_wanted"),
        "{english_only:?}"
    );
}

/// Dedicated Radarr `Movies/Movie.cs:77-118` (`IsAvailable(int delay = 0)`) boundary tests:
/// (a) `released` fallback at `in_cinemas + 90 days` (rejected at +89d, accepted at +90d;
///     delay applies to finite dates only; `announced`/`tba` have no date barrier).
/// (b) `minimum_availability = 'in_cinemas'` with `in_cinemas = tomorrow` and
///     `digital_release = yesterday` (`delay = 0`): background `Rss` rejects while explicit
///     `UserSearch` accepts, and `UserSearch` bypasses availability/delay ONLY (never quality,
///     blocklist, or release restrictions).
#[tokio::test]
async fn movie_availability_matches_radarr_boundaries_and_user_search_bypass_is_narrow() {
    let _serial = TERM_ADMISSION.lock().await;
    let scratch = Scratch(
        std::env::temp_dir().join(format!("hrrdarr-radarr-avail-{}", uuid::Uuid::new_v4())),
    );
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Database::open_local(scratch.0.join("test.db"))
        .await
        .unwrap();
    let c = db.connect().await.unwrap();
    let provider = fixture_indexer(&c).await;
    c.execute_batch(
        "UPDATE quality_definitions SET min_size=0;
         INSERT INTO quality_profiles VALUES(2,'movies','HD 1080p');
         INSERT INTO quality_profile_items(profile_id,media_type,quality_id,position,allowed) VALUES
            (2,'movies',3,0,1),
            (2,'movies',5,1,0);
         INSERT INTO quality_profile_policies(profile_id,media_type,upgrade_allowed,cutoff_quality_id,min_format_score,cutoff_format_score,min_upgrade_format_score,language_id) VALUES
            (2,'movies',1,3,0,0,1,-1);
         INSERT INTO movie_metadata(id,tmdb_id,title,year,runtime,in_cinemas,digital_release,physical_release)
            VALUES(1,201,'Harbor',2026,100,'2026-10-01 12:00:00',NULL,NULL);
         INSERT INTO movies(id,metadata_id,path) VALUES(1,1,'/synthetic/movie-avail');
         INSERT INTO library_settings(media_type,movie_id,quality_profile_id,minimum_availability)
            VALUES('movies',1,2,'released');
         INSERT INTO release_delay_policies VALUES('tv',0,0,0),('movies',0,0,0);",
    )
    .await
    .unwrap();

    // Pick dates strictly after `release()`'s `pubDate` (`2026-09-24T12:00:00Z`) so torrent
    // publication delay never interferes with availability-boundary assertions.
    let t0 = chrono::DateTime::parse_from_rfc3339("2026-10-01T12:00:00Z")
        .unwrap()
        .timestamp();
    let day = 86_400_i64;
    let eval = async |title: &str, ctx: SearchContext, now: i64| {
        search::evaluate(
            &c,
            MediaDomain::Movies,
            provider,
            &release(title, false),
            ctx,
            now,
        )
        .await
        .unwrap()
    };

    // (a) `released` with only `in_cinemas` falls back to `in_cinemas + 90 days`.
    let r89 = eval(
        "Harbor.2026.1080p.WEB-DL",
        SearchContext::Rss,
        t0 + 89 * day,
    )
    .await;
    assert_eq!(r89.disposition, Disposition::Reject, "{r89:?}");
    assert!(
        r89.reasons.iter().any(|r| r == "movie_unavailable"),
        "{r89:?}"
    );
    let r90_minus_1s = eval(
        "Harbor.2026.1080p.WEB-DL",
        SearchContext::Rss,
        t0 + 90 * day - 1,
    )
    .await;
    assert_eq!(
        r90_minus_1s.disposition,
        Disposition::Reject,
        "{r90_minus_1s:?}"
    );
    assert!(
        r90_minus_1s
            .reasons
            .iter()
            .any(|r| r == "movie_unavailable"),
        "{r90_minus_1s:?}"
    );
    let r90 = eval(
        "Harbor.2026.1080p.WEB-DL",
        SearchContext::Rss,
        t0 + 90 * day,
    )
    .await;
    assert_eq!(r90.disposition, Disposition::Accept, "{r90:?}");

    // Positive delay shifts finite fallback date (`in_cinemas + 90d + delay`).
    c.execute(
        "UPDATE release_delay_policies SET availability_delay_days=5 WHERE media_type='movies'",
        (),
    )
    .await
    .unwrap();
    let d94 = eval(
        "Harbor.2026.1080p.WEB-DL",
        SearchContext::Rss,
        t0 + 94 * day,
    )
    .await;
    assert_eq!(d94.disposition, Disposition::Reject, "{d94:?}");
    assert!(
        d94.reasons.iter().any(|r| r == "movie_unavailable"),
        "{d94:?}"
    );
    let d95 = eval(
        "Harbor.2026.1080p.WEB-DL",
        SearchContext::Rss,
        t0 + 95 * day,
    )
    .await;
    assert_eq!(d95.disposition, Disposition::Accept, "{d95:?}");

    // Negative delay shifts finite fallback date earlier (`in_cinemas + 90d - 3d`).
    c.execute(
        "UPDATE release_delay_policies SET availability_delay_days=-3 WHERE media_type='movies'",
        (),
    )
    .await
    .unwrap();
    let d86 = eval(
        "Harbor.2026.1080p.WEB-DL",
        SearchContext::Rss,
        t0 + 86 * day,
    )
    .await;
    assert_eq!(d86.disposition, Disposition::Reject, "{d86:?}");
    let d87 = eval(
        "Harbor.2026.1080p.WEB-DL",
        SearchContext::Rss,
        t0 + 87 * day,
    )
    .await;
    assert_eq!(d87.disposition, Disposition::Accept, "{d87:?}");

    // Infinite upper bound (all dates NULL -> DateTime.MaxValue) is NOT made available by a negative delay.
    c.execute(
        "UPDATE movie_metadata SET in_cinemas=NULL,digital_release=NULL,physical_release=NULL WHERE id=1",
        (),
    )
    .await
    .unwrap();
    c.execute(
        "UPDATE release_delay_policies SET availability_delay_days=-365 WHERE media_type='movies'",
        (),
    )
    .await
    .unwrap();
    let nodates = eval(
        "Harbor.2026.1080p.WEB-DL",
        SearchContext::Rss,
        t0 + 3650 * day,
    )
    .await;
    assert_eq!(nodates.disposition, Disposition::Reject, "{nodates:?}");
    assert!(
        nodates.reasons.iter().any(|r| r == "movie_unavailable"),
        "{nodates:?}"
    );
    let nodates_user = eval("Harbor.2026.1080p.WEB-DL", SearchContext::UserSearch, t0).await;
    assert_eq!(
        nodates_user.disposition,
        Disposition::Accept,
        "{nodates_user:?}"
    );

    // `announced` and `tba` have NO date barrier even with large positive delay and missing/future dates.
    c.execute(
        "UPDATE release_delay_policies SET availability_delay_days=365 WHERE media_type='movies'",
        (),
    )
    .await
    .unwrap();
    for mode in ["announced", "tba"] {
        c.execute(
            "UPDATE library_settings SET minimum_availability=? WHERE movie_id=1",
            [mode],
        )
        .await
        .unwrap();
        let res = eval("Harbor.2026.1080p.WEB-DL", SearchContext::Rss, t0).await;
        assert_eq!(res.disposition, Disposition::Accept, "{mode}: {res:?}");
    }

    // Earliest of `physical_release` and `digital_release` wins under `released`.
    c.execute(
        "UPDATE library_settings SET minimum_availability='released' WHERE movie_id=1",
        (),
    )
    .await
    .unwrap();
    c.execute(
        "UPDATE release_delay_policies SET availability_delay_days=0 WHERE media_type='movies'",
        (),
    )
    .await
    .unwrap();
    c.execute(
        "UPDATE movie_metadata SET in_cinemas='2026-01-01 00:00:00',digital_release='2026-10-03 12:00:00',physical_release='2026-10-11 12:00:00' WHERE id=1",
        (),
    )
    .await
    .unwrap();
    assert_eq!(
        eval("Harbor.2026.1080p.WEB-DL", SearchContext::Rss, t0 + day)
            .await
            .disposition,
        Disposition::Reject
    );
    assert_eq!(
        eval("Harbor.2026.1080p.WEB-DL", SearchContext::Rss, t0 + 2 * day)
            .await
            .disposition,
        Disposition::Accept
    );

    // (b) `minimum_availability = 'in_cinemas'` with `in_cinemas = tomorrow` and
    //     `digital_release = yesterday` (`delay = 0`): `InCinemas.HasValue` governs,
    //     so background `Rss` rejects while explicit `UserSearch` accepts.
    let now = chrono::DateTime::parse_from_rfc3339("2026-10-10T12:00:00Z")
        .unwrap()
        .timestamp();
    c.execute(
        "UPDATE library_settings SET minimum_availability='in_cinemas' WHERE movie_id=1",
        (),
    )
    .await
    .unwrap();
    c.execute(
        "UPDATE movie_metadata SET in_cinemas='2026-10-11 12:00:00',digital_release='2026-10-09 12:00:00',physical_release=NULL WHERE id=1",
        (),
    )
    .await
    .unwrap();
    let rss_in_cinemas = eval("Harbor.2026.1080p.WEB-DL", SearchContext::Rss, now).await;
    assert_eq!(
        rss_in_cinemas.disposition,
        Disposition::Reject,
        "{rss_in_cinemas:?}"
    );
    assert!(
        rss_in_cinemas
            .reasons
            .iter()
            .any(|r| r == "movie_unavailable"),
        "{rss_in_cinemas:?}"
    );
    let user_in_cinemas = eval("Harbor.2026.1080p.WEB-DL", SearchContext::UserSearch, now).await;
    assert_eq!(
        user_in_cinemas.disposition,
        Disposition::Accept,
        "{user_in_cinemas:?}"
    );

    // Verify `UserSearch` bypasses availability & delay ONLY — it still rejects quality,
    // release restrictions, and blocklist entries!
    // 1) Disallowed quality (720p WEB-DL is quality_id=5, allowed=0).
    let bad_quality = eval("Harbor.2026.720p.WEB-DL", SearchContext::UserSearch, now).await;
    assert_eq!(
        bad_quality.disposition,
        Disposition::Reject,
        "{bad_quality:?}"
    );
    assert!(
        !bad_quality.reasons.iter().any(|r| r == "movie_unavailable"),
        "{bad_quality:?}"
    );
    assert!(
        bad_quality
            .reasons
            .iter()
            .any(|r| r == "quality_not_allowed"),
        "{bad_quality:?}"
    );

    // 2) Release profile restriction (`ignored` term).
    c.execute(
        "INSERT INTO release_profiles(id,media_type,name,enabled,required_json,ignored_json) VALUES(1,'movies','NoBadTag',1,'[]','[\"FORBIDDEN\"]')",
        (),
    )
    .await
    .unwrap();
    let restricted = eval(
        "Harbor.2026.1080p.WEB-DL.FORBIDDEN",
        SearchContext::UserSearch,
        now,
    )
    .await;
    assert_eq!(
        restricted.disposition,
        Disposition::Reject,
        "{restricted:?}"
    );
    assert!(
        !restricted.reasons.iter().any(|r| r == "movie_unavailable"),
        "{restricted:?}"
    );
    assert!(
        restricted
            .reasons
            .iter()
            .any(|r| r.contains("ignored") || r.contains("term") || r.contains("restriction")),
        "{restricted:?}"
    );
    c.execute("DELETE FROM release_profiles WHERE id=1", ())
        .await
        .unwrap();

    // 3) Blocklist entry.
    c.execute_batch(
        "INSERT INTO snapshot_imports(application,fingerprint,schema_version) VALUES('radarr','fp-avail-test',1);
         INSERT INTO snapshot_blocklist(application,fingerprint,source_id,facts_digest)
         VALUES('radarr','fp-avail-test',1,'0000000000000000000000000000000000000000000000000000000000000001');
         INSERT INTO blocklist_entries(application,fingerprint,source_id,media_type,movie_id,occurred_at,source_title)
         VALUES('radarr','fp-avail-test',1,'movies',1,'2026-09-24 00:00:00','Harbor.2026.1080p.WEB-DL');",
    )
    .await
    .unwrap();
    let blocklisted = eval("Harbor.2026.1080p.WEB-DL", SearchContext::UserSearch, now).await;
    assert_eq!(
        blocklisted.disposition,
        Disposition::Reject,
        "{blocklisted:?}"
    );
    assert!(
        !blocklisted.reasons.iter().any(|r| r == "movie_unavailable"),
        "{blocklisted:?}"
    );
    assert!(
        blocklisted
            .reasons
            .iter()
            .any(|r| r == "blocklisted_release"),
        "{blocklisted:?}"
    );
}

#[tokio::test]
async fn expanded_tv_parser_forms_drive_typed_decisions() {
    let _serial = TERM_ADMISSION.lock().await;
    let scratch =
        Scratch(std::env::temp_dir().join(format!("hrrdarr-p896-tv-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Database::open_local(scratch.0.join("test.db"))
        .await
        .unwrap();
    let c = db.connect().await.unwrap();
    let provider = fixture_indexer(&c).await;
    c.execute_batch(
        "INSERT INTO quality_profiles VALUES(1,'tv','HD');
         INSERT INTO quality_profile_items(profile_id,media_type,quality_id,position,allowed) VALUES(1,'tv',3,0,1);
         INSERT INTO quality_profile_policies(profile_id,media_type,upgrade_allowed,cutoff_quality_id,min_format_score,cutoff_format_score,min_upgrade_format_score,language_id) VALUES
            (1,'tv',1,3,0,0,1,NULL);
         INSERT INTO series(id,tvdb_id,title,path) VALUES(1,101,'Harbor','/synthetic/tv');
         INSERT INTO seasons(series_id,number) VALUES(1,1),(1,2);
         INSERT INTO episodes(id,series_id,season,number,title,runtime,air_date,absolute_episode_number) VALUES
            (1,1,1,1,'One',45,'2024-02-29',1),
            (2,1,1,2,'Two',45,NULL,2),
            (3,1,1,3,'Three',45,NULL,3);
         INSERT INTO library_settings(media_type,series_id,quality_profile_id,series_type,use_scene_numbering) VALUES
            ('tv',1,1,'anime',0);",
    )
    .await
    .unwrap();

    // TV typed refusals for multi-season, partial-season, and split-episode releases.
    for (title, expected_reason) in [
        ("Harbor.S01-S05.1080p.WEB-DL", "multi_season_pack"),
        ("Harbor.Complete.Series.1080p.WEB-DL", "multi_season_pack"),
        ("Harbor.S01.Part.1.1080p.WEB-DL", "partial_season_pack"),
        ("Harbor.S01E01a.1080p.WEB-DL", "split_episode"),
    ] {
        let d = search::evaluate(
            &c,
            MediaDomain::Tv,
            provider,
            &release(title, true),
            SearchContext::UserSearch,
            1790253000,
        )
        .await
        .unwrap();
        assert_eq!(d.disposition, Disposition::Reject, "{title}: {d:?}");
        assert_eq!(d.reasons, [expected_reason], "{title}: {d:?}");
    }

    // TV anime multi-episode range, dashless title, Ep 03, and compact/DMY daily resolve cleanly.
    let range = search::evaluate(
        &c,
        MediaDomain::Tv,
        provider,
        &release("[Sub] Harbor - 01-03 [1080p] WEB-DL", true),
        SearchContext::UserSearch,
        1790253000,
    )
    .await
    .unwrap();
    assert_eq!(range.disposition, Disposition::Accept, "{range:?}");
    assert_eq!(
        range.target,
        Some(ReleaseTarget::Tv {
            series_id: 1,
            episode_ids: vec![1, 2, 3],
        })
    );

    for (title, ep_id) in [
        ("[Sub] Harbor 02 [1080p] WEB-DL", 2),
        ("Harbor Ep 03 1080p WEB-DL", 3),
        ("Harbor.20240229.1080p.WEB-DL", 1),
        ("Harbor.29.02.2024.Part.1.1080p.WEB-DL", 1),
    ] {
        let d = search::evaluate(
            &c,
            MediaDomain::Tv,
            provider,
            &release(title, true),
            SearchContext::UserSearch,
            1790253000,
        )
        .await
        .unwrap();
        assert_eq!(d.disposition, Disposition::Accept, "{title}: {d:?}");
        assert_eq!(
            d.target,
            Some(ReleaseTarget::Tv {
                series_id: 1,
                episode_ids: vec![ep_id],
            }),
            "{title}"
        );
    }
}

#[tokio::test]
async fn expanded_movie_parser_ids_and_yearless_drive_decisions() {
    let _serial = TERM_ADMISSION.lock().await;
    let scratch =
        Scratch(std::env::temp_dir().join(format!("hrrdarr-p896-mv-{}", uuid::Uuid::new_v4())));
    std::fs::create_dir(&scratch.0).unwrap();
    let db = Database::open_local(scratch.0.join("test.db"))
        .await
        .unwrap();
    let c = db.connect().await.unwrap();
    let provider = fixture_indexer(&c).await;
    c.execute_batch(
        "INSERT INTO quality_profiles VALUES(2,'movies','HD');
         INSERT INTO quality_profile_items(profile_id,media_type,quality_id,position,allowed) VALUES(2,'movies',3,0,1);
         INSERT INTO quality_profile_policies(profile_id,media_type,upgrade_allowed,cutoff_quality_id,min_format_score,cutoff_format_score,min_upgrade_format_score,language_id) VALUES
            (2,'movies',1,3,0,0,1,-1);
         INSERT INTO movie_metadata(id,tmdb_id,imdb_id,title,year,runtime) VALUES
            (1,201,'tt1000001','Harbor',1980,100),
            (2,202,'tt1000002','Harbor',2020,100),
            (3,203,'tt1000003','Solo',2018,100);
         INSERT INTO movies(id,metadata_id,path) VALUES
            (1,1,'/synthetic/m1'),(2,2,'/synthetic/m2'),(3,3,'/synthetic/m3');
         INSERT INTO library_settings(media_type,movie_id,quality_profile_id,minimum_availability) VALUES
            ('movies',1,2,'released'),('movies',2,2,'released'),('movies',3,2,'released');",
    )
    .await
    .unwrap();

    // Movie yearless ID tags disambiguate remakes; yearless unique title accepts;
    // yearless ambiguous remake rejects with ambiguous_library_match; wrong year still rejects.
    for (title, expected_movie) in [
        ("Harbor.tmdb-202.1080p.WEB-DL", Some(2)),
        ("Harbor.tt1000001.1080p.WEB-DL", Some(1)),
        ("Solo.1080p.WEB-DL", Some(3)),
    ] {
        let d = search::evaluate(
            &c,
            MediaDomain::Movies,
            provider,
            &release(title, false),
            SearchContext::UserSearch,
            1790253000,
        )
        .await
        .unwrap();
        assert_eq!(d.disposition, Disposition::Accept, "{title}: {d:?}");
        assert_eq!(
            d.target,
            expected_movie.map(|movie_id| ReleaseTarget::Movies { movie_id }),
            "{title}"
        );
    }

    let amb = search::evaluate(
        &c,
        MediaDomain::Movies,
        provider,
        &release("Harbor.1080p.WEB-DL", false),
        SearchContext::UserSearch,
        1790253000,
    )
    .await
    .unwrap();
    assert_eq!(amb.disposition, Disposition::Reject);
    assert_eq!(amb.reasons, ["ambiguous_library_match"]);

    let wrong_year = search::evaluate(
        &c,
        MediaDomain::Movies,
        provider,
        &release("Solo.1999.1080p.WEB-DL", false),
        SearchContext::UserSearch,
        1790253000,
    )
    .await
    .unwrap();
    assert_eq!(wrong_year.disposition, Disposition::Reject);
    assert_eq!(wrong_year.reasons, ["no_library_match"]);
}
