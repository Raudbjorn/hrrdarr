use super::*;

#[test]
fn movie_id_extraction_table() {
    for (input, title, year, imdb, tmdb, edition, quality) in [
        (
            "The.Matrix.1999.tt0133093.1080p.BluRay-GRP",
            "The Matrix",
            Some(1999),
            Some("tt0133093"),
            None,
            None,
            Some("Bluray-1080p"),
        ),
        (
            "The Matrix (1999) {tmdb-603}",
            "The Matrix",
            Some(1999),
            None,
            Some(603),
            None,
            None,
        ),
        (
            "The Matrix (1999) {imdb-tt0133093} {tmdb-603}",
            "The Matrix",
            Some(1999),
            Some("tt0133093"),
            Some(603),
            None,
            None,
        ),
        (
            "The Matrix (1999) [imdbid-TT0133093] [tmdbid-603] 2160p UHD BluRay x265",
            "The Matrix",
            Some(1999),
            Some("tt0133093"),
            Some(603),
            None,
            Some("Bluray-2160p"),
        ),
        (
            "Harbor {tmdb-101}",
            "Harbor",
            None,
            None,
            Some(101),
            None,
            None,
        ),
        (
            "Harbor {imdb-tt0133093}",
            "Harbor",
            None,
            Some("tt0133093"),
            None,
            None,
            None,
        ),
        (
            "Harbor.tmdb-101.1080p.WEB-DL",
            "Harbor",
            None,
            None,
            Some(101),
            None,
            Some("WEBDL-1080p"),
        ),
        (
            "Harbor.tt0133093.1080p.BluRay",
            "Harbor",
            None,
            Some("tt0133093"),
            None,
            None,
            Some("Bluray-1080p"),
        ),
        (
            "Harbor {tmdb-1999}",
            "Harbor",
            None,
            None,
            Some(1999),
            None,
            None,
        ),
        ("{tmdb-603}", "", None, None, Some(603), None, None),
        (
            "{tmdb-603} Harbor 1080p BluRay",
            "Harbor",
            None,
            None,
            Some(603),
            None,
            Some("Bluray-1080p"),
        ),
        (
            "Harbor.Directors.Cut.{tmdb-603}.1080p.BluRay",
            "Harbor",
            None,
            None,
            Some(603),
            Some("Directors Cut"),
            Some("Bluray-1080p"),
        ),
        (
            "The {tmdb-603} Matrix 1080p",
            "The Matrix",
            None,
            None,
            Some(603),
            None,
            Some("HDTV-1080p"),
        ),
        (
            "The {tmdb-603} Matrix",
            "The Matrix",
            None,
            None,
            Some(603),
            None,
            None,
        ),
        (
            "{tmdb-530915} 1917 1080p",
            "1917",
            None,
            None,
            Some(530915),
            None,
            Some("HDTV-1080p"),
        ),
        (
            "{tmdb-530915} 1917 2019 1080p",
            "1917",
            Some(2019),
            None,
            Some(530915),
            None,
            Some("HDTV-1080p"),
        ),
    ] {
        let parsed = parse(input, false).unwrap_or_else(|e| panic!("{input}: {e}"));
        assert_eq!(parsed.title, title, "{input}");
        assert_eq!(parsed.year, year, "{input}");
        assert_eq!(parsed.imdb_id.as_deref(), imdb, "{input}");
        assert_eq!(parsed.tmdb_id, tmdb, "{input}");
        assert_eq!(parsed.edition.as_deref(), edition, "{input}");
        assert_eq!(parsed.quality_name.as_deref(), quality, "{input}");
    }
    // ID tags embedded in technical tail do not truncate codecs, languages, revisions, or group.
    let rich = parse(
        "Harbor.1982.1080p.WEB-DL.tmdb-603.x265.French.PROPER-GRP",
        false,
    )
    .unwrap();
    assert_eq!(rich.tmdb_id, Some(603));
    assert_eq!(rich.video_codec.as_deref(), Some("x265"));
    assert_eq!(rich.languages, vec!["French"]);
    assert!(rich.revision_marker);
    assert_eq!(rich.revision.unwrap().version, 2);
    assert_eq!(
        release_group(
            "Harbor.1982.1080p.WEB-DL.tmdb-603.x265.French.PROPER-GRP",
            false
        ),
        Some("GRP")
    );
    assert_eq!(release_group("Harbor.1982.imdb-tt0133093", false), None);
}

#[test]
fn movie_yearless_and_safeguards_table() {
    for (input, title, year, edition, quality) in [
        (
            "Harbor.1080p.WEB-DL",
            "Harbor",
            None,
            None,
            Some("WEBDL-1080p"),
        ),
        (
            "Harbor.Directors.Cut.1080p.BluRay",
            "Harbor",
            None,
            Some("Directors Cut"),
            Some("Bluray-1080p"),
        ),
        (
            "1917.1080p.BluRay",
            "1917",
            None,
            None,
            Some("Bluray-1080p"),
        ),
        (
            "1917.2019.1080p.BluRay",
            "1917",
            Some(2019),
            None,
            Some("Bluray-1080p"),
        ),
        (
            "2001.A.Space.Odyssey.1968.2160p.BluRay",
            "2001 A Space Odyssey",
            Some(1968),
            None,
            Some("Bluray-2160p"),
        ),
        (
            "Harbor.1080p.2019.BluRay",
            "Harbor",
            Some(2019),
            None,
            Some("Bluray-1080p"),
        ),
    ] {
        let parsed = parse(input, false).unwrap_or_else(|e| panic!("{input}: {e}"));
        assert_eq!(parsed.title, title, "{input}");
        assert_eq!(parsed.year, year, "{input}");
        assert_eq!(parsed.edition.as_deref(), edition, "{input}");
        assert_eq!(parsed.quality_name.as_deref(), quality, "{input}");
    }
    // Yearless title-with-edition keeps TitleChoices disambiguation intact (including interior IDs).
    for sample in [
        "The.Final.Cut.1080p.BluRay",
        "The {tmdb-101} Final Cut 1080p",
    ] {
        let mut parsed_fc = parse(sample, false).unwrap();
        let choices = TitleChoices::new(sample, Some(&parsed_fc));
        let rank = choices.rank("The Final Cut").expect(sample);
        choices.apply(rank, &mut parsed_fc);
        assert_eq!(parsed_fc.title, "The Final Cut", "{sample}");
        assert_eq!(parsed_fc.edition, None, "{sample}");
    }

    // Folder classification recognizes ID-tagged folders as release identities, not plain folders.
    assert!(names_release("Harbor {tmdb-101}", false));
    assert!(!plain_folder("Harbor {tmdb-101}", false));
    assert!(names_release("Harbor {imdb-tt0133093}", false));
    assert!(!plain_folder("Harbor {imdb-tt0133093}", false));

    for (input, err) in [
        ("Harbor", "missing_movie_year"),
        ("Film", "missing_movie_year"),
        ("A trailerless clip", "missing_movie_year"),
        ("1080p.WEB-DL", "missing_release_title"),
        ("Harbor {tmdb-101} {tmdb-202}", "ambiguous_movie_id"),
        (
            "Harbor {imdb-tt0133093} {imdb-tt0133094}",
            "ambiguous_movie_id",
        ),
        ("Harbor {tmdb-0}", "missing_movie_year"),
        ("Harbor tt12345", "missing_movie_year"),
    ] {
        assert_eq!(parse(input, false).unwrap_err(), err, "{input}");
    }
}

#[test]
fn legacy_numbering_json_deserializes() {
    let legacy_abs: Numbering =
        serde_json::from_value(serde_json::json!({"kind": "absolute", "episode": 23})).unwrap();
    assert_eq!(
        legacy_abs,
        Numbering::Absolute {
            episodes: vec![23],
            special_episode: None,
        }
    );
    let legacy_daily: Numbering =
        serde_json::from_value(serde_json::json!({"kind": "daily", "date": "2026-09-24"})).unwrap();
    assert_eq!(
        legacy_daily,
        Numbering::Daily {
            date: "2026-09-24".into(),
            part: None,
        }
    );
    let multi: Numbering =
        serde_json::from_value(serde_json::json!({"kind": "multi_season", "seasons": [1, 2]}))
            .unwrap();
    assert_eq!(
        multi,
        Numbering::MultiSeason {
            seasons: vec![1, 2],
            is_multi_season: true,
        }
    );
}
