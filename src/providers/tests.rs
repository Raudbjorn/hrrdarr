//! Unit tests for provider error mapping, root namespaces, and communication probes.

/// An unstable enumeration is retried by candidate reconciliation, which only treats a
/// non-retryable error or `NotObserved` as a stopping point; it must stay distinguishable
/// from both (issue #48).
#[test]
fn unstable_client_listing_is_a_retryable_error() {
    let (error, category) = super::qbit_error(super::qbittorrent::QbitError::Unstable);
    assert_eq!(category, "transport_error");
    assert!(matches!(
        error,
        super::Error::Plain(_, "listing_unstable", _)
    ));
    let refresh = super::refresh_error(error);
    assert!(refresh.retryable, "{}", refresh.code);
    assert_ne!(refresh.code, "provider_unavailable");
}
#[test]
fn download_root_namespace_requires_posix_or_explicit_mapping() {
    assert_eq!(super::local_download_root("/"), Some("/".into()));
    assert_eq!(
        super::local_download_root("/media//downloads/"),
        Some("/media/downloads".into())
    );
    for invalid in [
        "//server/share",
        "\\\\server\\share",
        "C:/downloads",
        "relative",
        "/a/../b",
        "/a\0b",
    ] {
        assert_eq!(super::local_download_root(invalid), None, "{invalid}");
    }
}
use super::*;
#[test]
fn operation_policy_requires_intent_global_scope_and_strict_flags() {
    let value = serde_json::json!({"implementation":"torznab","endpoint":"https://example.test/api","tv":{"categories":[5030],"anime_categories":[],"enable_rss":false},"movies":{"categories":[2000],"enable_automatic_search":false,"enable_interactive_search":false}});
    let settings: ProviderSettings = serde_json::from_value(value.clone()).unwrap();
    let mut provider = Provider {
        id: Uuid::nil(),
        revision: 1,
        name: "policy".into(),
        enabled: true,
        priority: 1,
        http_timeout_seconds: None,
        remove_completed_downloads: None,
        remove_failed_downloads: None,
        season_search_maximum_single_episode_age: None,
        seed_criteria: None,
        settings,
        has_credentials: false,
        test_supported: true,
        test_status: TestStatus::NeverTested,
        last_test: None,
    };
    for (domain, expected) in [
        (MediaDomain::Tv, [false, true, true]),
        (MediaDomain::Movies, [true, false, false]),
    ] {
        for (operation, expected) in [
            IndexerOperation::Rss,
            IndexerOperation::Automatic,
            IndexerOperation::Interactive,
        ]
        .into_iter()
        .zip(expected)
        {
            assert_eq!(
                indexer_operation_enabled(&provider, domain, operation),
                expected
            );
        }
    }
    let rss = indexer::IndexerSearch::Rss {
        media_type: MediaDomain::Movies,
        offset: 0,
        query_index: 0,
        limit: 10,
    };
    assert!(request_policy(&provider, IndexerOperation::Rss, &rss));
    assert!(!request_policy(
        &provider,
        IndexerOperation::Interactive,
        &rss
    ));
    assert!(!request_policy(
        &provider,
        IndexerOperation::Automatic,
        &rss
    ));
    let tv: indexer::IndexerSearch = serde_json::from_value(serde_json::json!({"kind":"tv","title":"Show","numbering":{"kind":"episode","season":1,"episode":1}})).unwrap();
    assert!(!request_policy(&provider, IndexerOperation::Rss, &tv));
    assert!(request_policy(&provider, IndexerOperation::Automatic, &tv));
    provider.enabled = false;
    assert!(!request_policy(&provider, IndexerOperation::Rss, &rss));
    provider.enabled = true;
    if let ProviderSettings::Torznab { movies, .. } = &mut provider.settings {
        *movies = None;
    }
    assert!(!request_policy(&provider, IndexerOperation::Rss, &rss));
    provider.settings = serde_json::from_value(serde_json::json!({"implementation":"qbittorrent","endpoint":"https://example.test","tv":{"category":"tv","imported_category":null,"recent_priority":0,"older_priority":0},"movies":null})).unwrap();
    assert!(!request_policy(&provider, IndexerOperation::Automatic, &tv));
    for invalid in [
        serde_json::Value::Null,
        serde_json::json!(1),
        serde_json::json!("true"),
    ] {
        let mut malformed = value.clone();
        malformed["tv"]["enable_rss"] = invalid;
        assert!(serde_json::from_value::<ProviderSettings>(malformed).is_err());
    }
}
#[test]
fn directory_client_categories_reject_dot_components_in_both_domains() {
    for implementation in [
        "aria2",
        "downloadstation",
        "deluge",
        "rtorrent",
        "utorrent",
        "flood",
    ] {
        for media in ["tv", "movies"] {
            for category in [".", "..", ".tv", "tv..", "tv"] {
                let mut value = serde_json::json!({"implementation":implementation,"endpoint":"http://127.0.0.1:1/","tv":null,"movies":null});
                value[media] = serde_json::json!({"category":category});
                let settings: ProviderSettings = serde_json::from_value(value).unwrap();
                // uTorrent can append the label to the completed directory (dir_add_label).
                let directory_escape =
                    matches!(implementation, "aria2" | "downloadstation" | "utorrent")
                        && matches!(category, "." | "..");
                assert_eq!(
                    settings.validate().is_ok(),
                    !directory_escape,
                    "{implementation} {media} {category}"
                );
            }
        }
    }
}

#[test]
fn configuration_wire_and_domain_validation_are_closed() {
    let input = serde_json::json!({"revision":1,"name":"Indexer","enabled":true,"priority":1,"settings":{"implementation":"newznab","endpoint":"https://example.invalid/api","tv":null,"movies":{"categories":[2147483647]}}});
    let update: ProviderUpdate = serde_json::from_value(input.clone()).unwrap();
    validate(&update.config).unwrap();
    assert!(matches!(update.config.credentials, Change::Missing));
    for (field, value) in [
        ("credentials", serde_json::Value::Null),
        (
            "credentials",
            serde_json::json!({"kind":"api_key","api_key":"valid"}),
        ),
    ] {
        let mut value_input = input.clone();
        value_input[field] = value;
        let parsed: ProviderUpdate = serde_json::from_value(value_input).unwrap();
        validate(&parsed.config).unwrap();
    }
    let mut unknown = input.clone();
    unknown["ignored"] = true.into();
    assert!(serde_json::from_value::<ProviderUpdate>(unknown).is_err());
    let mut absent = input.clone();
    absent["settings"].as_object_mut().unwrap().remove("tv");
    assert!(
        serde_json::from_value::<ProviderUpdate>(absent).is_err(),
        "Generated required-nullable scopes match actual deserialization"
    );
    for endpoint in [
        " https://example.invalid/api",
        "https://example.invalid/api ",
        r"https://example.invalid\api",
        "https://key@example.invalid/api",
        "https://example.invalid/api?apikey=secret",
        "https://example.invalid/api#secret",
    ] {
        let mut invalid = input.clone();
        invalid["settings"]["endpoint"] = endpoint.into();
        assert!(
            validate(
                &serde_json::from_value::<ProviderUpdate>(invalid)
                    .unwrap()
                    .config
            )
            .is_err()
        );
    }
    // qBittorrent allows nested categories, but not malformed separators (both reference validators).
    for (category, valid) in [
        ("tv/anime", true),
        ("/tv", false),
        ("tv/", false),
        ("tv//anime", false),
        (r"tv\anime", false),
    ] {
        let settings = ProviderSettings::Qbittorrent {
            endpoint: "https://example.invalid".into(),
            tv: Some(DownloadScope {
                category: category.into(),
                imported_category: None,
                recent_priority: 0,
                older_priority: 1,
                ..Default::default()
            }),
            movies: None,
        };
        assert_eq!(settings.validate().is_ok(), valid);
    }
    // Migration rejects conflicting hierarchies before startup; stored and incoming settings use the same rule.
    let legacy = ProviderSettings::Qbittorrent {
        endpoint: "https://example.invalid".into(),
        tv: Some(DownloadScope {
            category: "media".into(),
            ..Default::default()
        }),
        movies: Some(DownloadScope {
            category: "media/movies".into(),
            ..Default::default()
        }),
    };
    assert!(legacy.validate().is_err());
    // Upstream category IDs are signed integers, not an invented six-digit ceiling.
    let mut invalid = input;
    invalid["settings"]["movies"]["categories"] = serde_json::json!([2147483648u32]);
    assert!(
        validate(
            &serde_json::from_value::<ProviderUpdate>(invalid)
                .unwrap()
                .config
        )
        .is_err()
    );
}

#[cfg(test)]
mod communication_error_tests {
    use super::*;
    #[test]
    fn raw_probe_classification_keeps_local_limits_unevaluated_and_legacy_errors() {
        use CommunicationProbeError::*;
        use http::HttpError as H;
        use qbittorrent::QbitError as Q;
        for error in [
            H::Authentication,
            H::CloudflareChallenge,
            H::Transport,
            H::Timeout,
            H::Redirect,
            H::InvalidResponse,
            H::RateLimited {
                retry_after_seconds: Some(60),
            },
        ] {
            assert_eq!(communication_error(Q::Http(error)), RemoteFailure);
        }
        for error in [
            Q::UnsupportedVersion,
            Q::InvalidResponse,
            Q::Rejected,
            Q::NotFound,
        ] {
            assert_eq!(communication_error(error), RemoteFailure);
        }
        for error in [
            Q::UnsupportedFeature,
            Q::InvalidRequest,
            Q::ScopeConflict,
            Q::Http(H::Busy),
            Q::Http(H::ResponseTooLarge),
            Q::Http(H::LocalUnavailable { timeout: false }),
        ] {
            assert_eq!(communication_error(error), Unevaluated("check_failed"));
        }
        assert_eq!(
            communication_error(Q::Http(H::LocalUnavailable { timeout: true })),
            Unevaluated("check_timeout")
        );
        for timeout in [false, true] {
            let local = refresh_error(http_error(H::LocalUnavailable { timeout }).0);
            let prior =
                refresh_error(http_error(if timeout { H::Timeout } else { H::Transport }).0);
            assert_eq!(
                (local.code, local.retryable, local.retry_after_seconds),
                (prior.code, prior.retryable, prior.retry_after_seconds)
            );
        }
    }
}
