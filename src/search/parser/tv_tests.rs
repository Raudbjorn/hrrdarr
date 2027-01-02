use super::*;

#[test]
fn tv_multi_season_packs_table() {
    for (input, title, seasons, quality) in [
        (
            "Harbor.S01-S05.1080p.WEB-DL-GRP",
            "Harbor",
            vec![1, 2, 3, 4, 5],
            Some("WEBDL-1080p"),
        ),
        (
            "Harbor.S01-05.720p.BluRay",
            "Harbor",
            vec![1, 2, 3, 4, 5],
            Some("Bluray-720p"),
        ),
        (
            "Harbor.S00-S03.1080p.WEB-DL",
            "Harbor",
            vec![0, 1, 2, 3],
            Some("WEBDL-1080p"),
        ),
        (
            "Harbor.S01+S02+S03.1080p.WEB-DL",
            "Harbor",
            vec![1, 2, 3],
            Some("WEBDL-1080p"),
        ),
        (
            "Harbor S01 - S05 1080p BluRay",
            "Harbor",
            vec![1, 2, 3, 4, 5],
            Some("Bluray-1080p"),
        ),
        (
            "Harbor.S01.to.S04.1080p.WEB-DL",
            "Harbor",
            vec![1, 2, 3, 4],
            Some("WEBDL-1080p"),
        ),
        (
            "Harbor.S01.thru.03.720p.HDTV",
            "Harbor",
            vec![1, 2, 3],
            Some("HDTV-720p"),
        ),
        (
            "Harbor.Complete.S01-S05.1080p.BluRay",
            "Harbor",
            vec![1, 2, 3, 4, 5],
            Some("Bluray-1080p"),
        ),
        (
            "Harbor.The.Complete.Series.S01-S04.1080p.BluRay",
            "Harbor",
            vec![1, 2, 3, 4],
            Some("Bluray-1080p"),
        ),
        (
            "Harbor.Season.1-5.1080p.WEB-DL",
            "Harbor",
            vec![1, 2, 3, 4, 5],
            Some("WEBDL-1080p"),
        ),
        (
            "Harbor.Seasons.01-05.1080p.BluRay",
            "Harbor",
            vec![1, 2, 3, 4, 5],
            Some("Bluray-1080p"),
        ),
        (
            "Harbor.Season.1.to.5.720p.HDTV",
            "Harbor",
            vec![1, 2, 3, 4, 5],
            Some("HDTV-720p"),
        ),
        (
            "Harbor.Season.1.-.Season.3.1080p.WEB-DL",
            "Harbor",
            vec![1, 2, 3],
            Some("WEBDL-1080p"),
        ),
        (
            "Harbor.Complete.Series.1080p.BluRay-GRP",
            "Harbor",
            vec![],
            Some("Bluray-1080p"),
        ),
        (
            "Harbor - The Complete Series (1080p)",
            "Harbor",
            vec![],
            Some("HDTV-1080p"),
        ),
    ] {
        let parsed = parse(input, true).unwrap_or_else(|e| panic!("{input}: {e}"));
        assert_eq!(parsed.title, title, "{input}");
        assert_eq!(parsed.quality_name.as_deref(), quality, "{input}");
        let numbering = parsed.numbering.as_ref().expect(input);
        assert!(numbering.is_multi_season(), "{input}");
        assert_eq!(numbering.seasons(), seasons.as_slice(), "{input}");
        assert_eq!(
            parsed.numbering,
            Some(Numbering::MultiSeason {
                seasons: seasons.clone(),
                is_multi_season: true,
            }),
            "{input}"
        );
        let dl = parse_downloaded(input, true).unwrap_or_else(|e| panic!("dl {input}: {e}"));
        assert_eq!(
            dl.numbering,
            Some(DownloadedNumbering::MultiSeason {
                seasons,
                is_multi_season: true,
            }),
            "dl {input}"
        );
    }
    for invalid in [
        "Harbor.S05-S01.1080p.WEB-DL",
        "Harbor.S01-S01.1080p.WEB-DL",
        "Harbor.S01-S99.1080p.WEB-DL",
        "Harbor.Season.5-1.1080p.WEB-DL",
        "Complete.Series.1080p.BluRay",
        "Harbor.S01E02.S02E04.1080p.WEB-DL",
    ] {
        assert!(parse(invalid, true).is_err(), "{invalid}");
    }
    assert_eq!(
        parse("Harbor.S01-S05.1080p.WEB-DL", false).unwrap_err(),
        "wrong_media_numbering"
    );
    assert_eq!(
        parse("[Harbor] S01-S05 720p", true).unwrap().title,
        "Harbor"
    );
    // Single-season pack prefixes stay identical between release and downloaded parsing.
    for pack_name in [
        "Harbor.Complete.S01.1080p.WEB-DL",
        "Harbor.The.Complete.Series.S01.1080p.WEB-DL",
    ] {
        let rel = parse(pack_name, true).unwrap();
        let dl = parse_downloaded(pack_name, true).unwrap();
        assert_eq!(rel.title, "Harbor", "{pack_name}");
        assert_eq!(dl.parsed.title, rel.title, "dl {pack_name}");
        assert_eq!(
            dl.numbering,
            Some(DownloadedNumbering::Season { season: 1 })
        );
    }
}

#[test]
fn tv_anime_ranges_and_dashless_table() {
    for (input, title, episodes, quality, version) in [
        (
            "[Sub] Show - 01-12 [1080p]",
            "Show",
            (1..=12).collect::<Vec<_>>(),
            Some("HDTV-1080p"),
            1,
        ),
        (
            "[Sub] Show - 001-024v2 (720p) [ABCD1234]",
            "Show",
            (1..=24).collect(),
            Some("HDTV-720p"),
            2,
        ),
        (
            "[Sub] Show - 01~12 [1080p]",
            "Show",
            (1..=12).collect(),
            Some("HDTV-1080p"),
            1,
        ),
        (
            "[Sub] Show - 01 - 12 [1080p]",
            "Show",
            (1..=12).collect(),
            Some("HDTV-1080p"),
            1,
        ),
        (
            "[Sub] Show - 01 ~ Ep12v2 [1080p]",
            "Show",
            (1..=12).collect(),
            Some("HDTV-1080p"),
            2,
        ),
        (
            "[Sub] Show - 05 - 12 Angry Men [1080p]",
            "Show",
            vec![5],
            Some("HDTV-1080p"),
            1,
        ),
        (
            "Show - 12 - 7 Days [1080p]",
            "Show",
            vec![12],
            Some("HDTV-1080p"),
            1,
        ),
        (
            "[Sub] 86 - Ep 05 [1080p]",
            "86",
            vec![5],
            Some("HDTV-1080p"),
            1,
        ),
        (
            "[Sub] Show Season 2 - 05 [1080p]",
            "Show Season 2",
            vec![5],
            Some("HDTV-1080p"),
            1,
        ),
        (
            "[Sub] Show Season 2 - 01 [1080p]",
            "Show Season 2",
            vec![1],
            Some("HDTV-1080p"),
            1,
        ),
        ("[Sub] Show - 01 [20240229]", "Show", vec![1], None, 1),
        (
            "[Sub] Show 01-12 [1080p]",
            "Show",
            (1..=12).collect(),
            Some("HDTV-1080p"),
            1,
        ),
        (
            "Show.01-12.1080p.WEB-DL",
            "Show",
            (1..=12).collect(),
            Some("WEBDL-1080p"),
            1,
        ),
        (
            "[Sub] Show 01 [1080p]",
            "Show",
            vec![1],
            Some("HDTV-1080p"),
            1,
        ),
        (
            "[Sub] Show 01v2 [1080p]",
            "Show",
            vec![1],
            Some("HDTV-1080p"),
            2,
        ),
        (
            "[Sub] Mob Psycho 100 01 [1080p]",
            "Mob Psycho 100",
            vec![1],
            Some("HDTV-1080p"),
            1,
        ),
        ("[Sub] 86 01 [1080p]", "86", vec![1], Some("HDTV-1080p"), 1),
        (
            "[Sub] Show (2020) 05 [1080p]",
            "Show 2020",
            vec![5],
            Some("HDTV-1080p"),
            1,
        ),
        ("[Sub] Show 01 [ABCD1234]", "Show", vec![1], None, 1),
        ("Show 01 [1080p]", "Show", vec![1], Some("HDTV-1080p"), 1),
    ] {
        let parsed = parse(input, true).unwrap_or_else(|e| panic!("{input}: {e}"));
        assert_eq!(parsed.title, title, "{input}");
        assert_eq!(
            parsed.numbering,
            Some(Numbering::Absolute {
                episodes,
                special_episode: None,
            }),
            "{input}"
        );
        assert_eq!(parsed.quality_name.as_deref(), quality, "{input}");
        assert_eq!(parsed.revision.unwrap().version, version, "{input}");
    }
    for (input, title, episodes) in [
        ("[Sub] Show 01 [1080p]", "Show", vec![1]),
        ("[Sub] Show - 01~12 [1080p]", "Show", (1..=12).collect()),
        ("[Sub] Show - 01 - 12 [1080p]", "Show", (1..=12).collect()),
        ("[Sub] Show - 01 ~ 12 [1080p]", "Show", (1..=12).collect()),
        (
            "[Sub] Show - 01 ~ Ep12v2 [1080p]",
            "Show",
            (1..=12).collect(),
        ),
        ("[Sub] Show - 05 - 12 Angry Men [1080p]", "Show", vec![5]),
        ("Show - 12 - 7 Days [1080p]", "Show", vec![12]),
        ("[Sub] Show Season 2 - 05 [1080p]", "Show Season 2", vec![5]),
        ("[Sub] Show Season 2 - 01 [1080p]", "Show Season 2", vec![1]),
        ("[Sub] Show - 01 [20240229]", "Show", vec![1]),
        ("[Sub] 86 01 [1080p]", "86", vec![1]),
        ("24 Hours 10 1080p", "24 Hours", vec![10]),
        ("01", "", vec![1]),
        ("01-03", "", vec![1, 2, 3]),
        ("01~03", "", vec![1, 2, 3]),
    ] {
        let dl = parse_downloaded(input, true).unwrap_or_else(|e| panic!("dl {input}: {e}"));
        assert_eq!(dl.parsed.title, title, "dl {input}");
        assert_eq!(
            dl.numbering,
            Some(DownloadedNumbering::Absolute {
                episodes,
                special_episode: None,
            }),
            "dl {input}"
        );
    }
    let dl_v2 = parse_downloaded("[Sub] Show - 01 - 12v2 [1080p]", true).unwrap();
    assert_eq!(dl_v2.parsed.revision.unwrap().version, 2);
    assert_eq!(
        dl_v2.numbering,
        Some(DownloadedNumbering::Absolute {
            episodes: (1..=12).collect(),
            special_episode: None,
        })
    );
    let dl_large = parse_downloaded("[Sub] Show - 01 - 200 [1080p]", true).unwrap();
    assert_eq!(dl_large.parsed.numbering, None);
    assert_eq!(
        dl_large.numbering,
        Some(DownloadedNumbering::Absolute {
            episodes: (1..=200).collect(),
            special_episode: None,
        })
    );
    let dl_titleless_dec = parse_downloaded("[Sub] 12.5 [1080p]", true).unwrap();
    assert_eq!(dl_titleless_dec.parsed.title, "");
    assert_eq!(
        dl_titleless_dec.numbering,
        Some(DownloadedNumbering::Absolute {
            episodes: vec![],
            special_episode: Some("12.5".into()),
        })
    );
}

#[test]
fn tv_anime_decimals_ep_and_safeguards_table() {
    for (input, title, episodes, special, quality, version) in [
        (
            "[Sub] Show - 12.5 [1080p]",
            "Show",
            vec![],
            Some(12.5),
            Some("HDTV-1080p"),
            1,
        ),
        (
            "[Sub] Show - 12.5v2 [1080p]",
            "Show",
            vec![],
            Some(12.5),
            Some("HDTV-1080p"),
            2,
        ),
        (
            "[Sub] Show 12.5 [1080p]",
            "Show",
            vec![],
            Some(12.5),
            Some("HDTV-1080p"),
            1,
        ),
        (
            "Show.12.5.1080p.WEB-DL",
            "Show",
            vec![],
            Some(12.5),
            Some("WEBDL-1080p"),
            1,
        ),
        (
            "[Sub] Show - 00.5 [720p]",
            "Show",
            vec![],
            Some(0.5),
            Some("HDTV-720p"),
            1,
        ),
        (
            "Show Ep 05 1080p WEB-DL",
            "Show",
            vec![5],
            None,
            Some("WEBDL-1080p"),
            1,
        ),
        (
            "Show.Ep.05.720p.HDTV",
            "Show",
            vec![5],
            None,
            Some("HDTV-720p"),
            1,
        ),
        (
            "Show.Ep05.1080p.WEB-DL",
            "Show",
            vec![5],
            None,
            Some("WEBDL-1080p"),
            1,
        ),
        (
            "Show.Ep-05.1080p.WEB-DL",
            "Show",
            vec![5],
            None,
            Some("WEBDL-1080p"),
            1,
        ),
        (
            "[Sub] Show - Ep 05 [1080p]",
            "Show",
            vec![5],
            None,
            Some("HDTV-1080p"),
            1,
        ),
        (
            "Show Episode 05 1080p WEB-DL",
            "Show",
            vec![5],
            None,
            Some("WEBDL-1080p"),
            1,
        ),
        (
            "Show Ep 01-12 [1080p]",
            "Show",
            (1..=12).collect(),
            None,
            Some("HDTV-1080p"),
            1,
        ),
        (
            "Show.Ep01-12.1080p.WEB-DL",
            "Show",
            (1..=12).collect(),
            None,
            Some("WEBDL-1080p"),
            1,
        ),
        (
            "Show Ep 12.5 [1080p]",
            "Show",
            vec![],
            Some(12.5),
            Some("HDTV-1080p"),
            1,
        ),
        (
            "Show.Ep12.5.1080p.WEB-DL",
            "Show",
            vec![],
            Some(12.5),
            Some("WEBDL-1080p"),
            1,
        ),
        (
            "Show.Ep05v2.1080p.WEB-DL",
            "Show",
            vec![5],
            None,
            Some("WEBDL-1080p"),
            2,
        ),
    ] {
        let parsed = parse(input, true).unwrap_or_else(|e| panic!("{input}: {e}"));
        assert_eq!(parsed.title, title, "{input}");
        assert_eq!(
            parsed.numbering,
            Some(Numbering::Absolute {
                episodes,
                special_episode: special,
            }),
            "{input}"
        );
        assert_eq!(parsed.quality_name.as_deref(), quality, "{input}");
        assert_eq!(parsed.revision.unwrap().version, version, "{input}");
    }
    for invalid in [
        "[Sub] Show - 12-01 [1080p]",
        "[Sub] Show - 01-200 [1080p]",
        "[Sub] Show - 12 - 01 [1080p]",
        "[Sub] Show - 01 - 200 [1080p]",
        "Show Episode 001 - 500 [1080p]",
        "Show.Ep001-500.1080p.WEB-DL",
        "[Sub] Show (2020) [1080p]",
        "Harbor.2020.1080p.WEB-DL",
        "Harbor.2.1080p.WEB-DL",
        "Harbor.DD.5.1.1080p.WEB-DL",
        "Harbor.2.0.1080p.WEB-DL",
        "Harbor.H.264.1080p.WEB-DL",
        "Harbor.Epic.1080p.WEB-DL",
        "Harbor.1080p.WEB-DL",
    ] {
        assert!(parse(invalid, true).is_err(), "{invalid}");
    }
    assert_eq!(
        parse_downloaded("[Sub] Show - 12 - 01 [1080p]", true).unwrap_err(),
        "invalid_numbering"
    );
    assert_eq!(
        parse_downloaded("Show Episode 001 - 500 [1080p]", true).unwrap_err(),
        "unsupported_numbering"
    );
    assert_eq!(
        parse_downloaded("[Sub] Show - 12.5 [1080p]", true)
            .unwrap()
            .numbering,
        Some(DownloadedNumbering::Absolute {
            episodes: vec![],
            special_episode: Some("12.5".into()),
        })
    );
}

#[test]
fn tv_partial_seasons_and_split_episodes_table() {
    for (input, season, part, quality) in [
        ("Harbor.S01.Part.1.720p.HDTV", 1, 1, Some("HDTV-720p")),
        ("Harbor.S01.Part1.720p.HDTV", 1, 1, Some("HDTV-720p")),
        ("Harbor.S02.Pt.2.1080p.WEB-DL", 2, 2, Some("WEBDL-1080p")),
        ("Harbor.S02.Pt2.1080p.WEB-DL", 2, 2, Some("WEBDL-1080p")),
        (
            "Harbor.S01.-.Part.3.1080p.BluRay",
            1,
            3,
            Some("Bluray-1080p"),
        ),
        ("Harbor.Season.1.Part.2.720p.HDTV", 1, 2, Some("HDTV-720p")),
        (
            "Harbor.Season.3.Pt.1.1080p.WEB-DL",
            3,
            1,
            Some("WEBDL-1080p"),
        ),
    ] {
        let parsed = parse(input, true).unwrap_or_else(|e| panic!("{input}: {e}"));
        assert_eq!(parsed.title, "Harbor", "{input}");
        assert_eq!(parsed.quality_name.as_deref(), quality, "{input}");
        assert_eq!(
            parsed.numbering,
            Some(Numbering::PartialSeason { season, part }),
            "{input}"
        );
        assert!(parsed.numbering.as_ref().unwrap().is_partial_season());
        assert_eq!(
            parse_downloaded(input, true).unwrap().numbering,
            Some(DownloadedNumbering::PartialSeason { season, part }),
            "dl {input}"
        );
    }

    for (input, season, episode, part, version) in [
        ("Harbor.S01E01a.1080p.WEB-DL", 1, 1, "a", 1),
        ("Harbor.S01E01B.720p.HDTV", 1, 1, "b", 1),
        ("Harbor.S02E12c.1080p.WEB-DL", 2, 12, "c", 1),
        ("Harbor.S01E01d.1080p.WEB-DL", 1, 1, "d", 1),
        ("Harbor.1x01a.720p.HDTV", 1, 1, "a", 1),
        ("Harbor.S01.E01a.1080p.WEB-DL", 1, 1, "a", 1),
        ("Harbor.S01E01av2.1080p.WEB-DL", 1, 1, "a", 2),
        ("Harbor.Season.1.Episode.1a.1080p.WEB-DL", 1, 1, "a", 1),
    ] {
        let parsed = parse(input, true).unwrap_or_else(|e| panic!("{input}: {e}"));
        assert_eq!(parsed.title, "Harbor", "{input}");
        assert_eq!(
            parsed.numbering,
            Some(Numbering::SplitEpisode {
                season,
                episode,
                part: part.into(),
            }),
            "{input}"
        );
        assert!(parsed.numbering.as_ref().unwrap().is_split_episode());
        assert_eq!(parsed.revision.unwrap().version, version, "{input}");
        assert_eq!(
            parse_downloaded(input, true).unwrap().numbering,
            Some(DownloadedNumbering::SplitEpisode {
                season,
                episode,
                part: part.into(),
            }),
            "dl {input}"
        );
    }
    // Invalid numeric partial-season suffixes must reject rather than become full-season packs.
    for invalid_partial in [
        "Harbor.S01.Part.0.720p.HDTV",
        "Harbor.S01.Part0.720p.HDTV",
        "Harbor.Season.1.Part.1000.1080p.WEB-DL",
    ] {
        assert_eq!(
            parse(invalid_partial, true).unwrap_err(),
            "unsupported_numbering",
            "{invalid_partial}"
        );
        assert_eq!(
            parse_downloaded(invalid_partial, true).unwrap_err(),
            "unsupported_numbering",
            "dl {invalid_partial}"
        );
    }
    // Unrelated words starting with `part` still parse as a full season.
    assert_eq!(
        parse("Harbor.S01.Party.720p.HDTV", true).unwrap().numbering,
        Some(Numbering::Season { season: 1 })
    );
    // Episode titles starting with `A` must remain regular episodes, never split episodes.
    assert_eq!(
        parse("Harbor.S01E01.A.New.Hope.1080p.WEB-DL", true)
            .unwrap()
            .numbering,
        Some(Numbering::Episodes {
            season: 1,
            episodes: vec![1],
        })
    );
    assert_eq!(
        parse("Harbor.S01E01a.1080p.WEB-DL", false).unwrap_err(),
        "wrong_media_numbering"
    );
}

#[test]
fn tv_daily_formats_and_daily_part_table() {
    for (input, date, part, quality) in [
        (
            "Harbor.20240229.1080p.HDTV",
            "2024-02-29",
            None,
            Some("HDTV-1080p"),
        ),
        (
            "Harbor.20260924.720p.WEB-DL",
            "2026-09-24",
            None,
            Some("WEBDL-720p"),
        ),
        (
            "Harbor.29.02.2024.1080p.HDTV",
            "2024-02-29",
            None,
            Some("HDTV-1080p"),
        ),
        (
            "Harbor.24-09-2026.720p.HDTV",
            "2026-09-24",
            None,
            Some("HDTV-720p"),
        ),
        (
            "Harbor.2024-02-29.Part.1.1080p.HDTV",
            "2024-02-29",
            Some(1),
            Some("HDTV-1080p"),
        ),
        (
            "Harbor.2024-02-29.Part2.1080p.HDTV",
            "2024-02-29",
            Some(2),
            Some("HDTV-1080p"),
        ),
        (
            "Harbor.20240229.Pt.2.720p.WEB-DL",
            "2024-02-29",
            Some(2),
            Some("WEBDL-720p"),
        ),
        (
            "Harbor.29.02.2024.Part.1.720p.HDTV",
            "2024-02-29",
            Some(1),
            Some("HDTV-720p"),
        ),
        (
            "Harbor.2024-02-29-2.720p.HDTV",
            "2024-02-29",
            Some(2),
            Some("HDTV-720p"),
        ),
        (
            "Harbor.20240229-1.720p.HDTV",
            "2024-02-29",
            Some(1),
            Some("HDTV-720p"),
        ),
        (
            "Harbor.2024-02-29.P2.720p.HDTV",
            "2024-02-29",
            Some(2),
            Some("HDTV-720p"),
        ),
        (
            "Harbor.2024-02-29.2.720p.HDTV",
            "2024-02-29",
            Some(2),
            Some("HDTV-720p"),
        ),
        (
            "Harbor.2024-02-29.5.Things.You.Missed.720p.HDTV",
            "2024-02-29",
            None,
            Some("HDTV-720p"),
        ),
        (
            "Harbor.2024.02.03.2025.1080p.HDTV",
            "2024-02-03",
            None,
            Some("HDTV-1080p"),
        ),
        (
            "Harbor.1949.02.03.1080p.HDTV",
            "1949-02-03",
            None,
            Some("HDTV-1080p"),
        ),
        (
            "Harbor.1949-02-03.1080p.HDTV",
            "1949-02-03",
            None,
            Some("HDTV-1080p"),
        ),
        (
            "Harbor.03.02.1949.1080p.HDTV",
            "1949-02-03",
            None,
            Some("HDTV-1080p"),
        ),
    ] {
        let parsed = parse(input, true).unwrap_or_else(|e| panic!("{input}: {e}"));
        assert_eq!(parsed.title, "Harbor", "{input}");
        assert_eq!(parsed.quality_name.as_deref(), quality, "{input}");
        assert_eq!(
            parsed.numbering,
            Some(Numbering::Daily {
                date: date.into(),
                part,
            }),
            "{input}"
        );
    }
    for invalid in [
        "Harbor.20230229.1080p.HDTV",
        "Harbor.29.02.2023.1080p.HDTV",
        "Harbor.2023.02.29.1080p.HDTV",
        "Harbor.31.04.2024.720p.HDTV",
        "Harbor.20240229.20240301.1080p.HDTV",
        "Harbor.24.09.2026.25.09.2026.720p.HDTV",
    ] {
        assert!(parse(invalid, true).is_err(), "{invalid}");
    }
    // A trailing bracketed 8-digit hex hash is never mistaken for a compact YYYYMMDD date.
    let hash_like_date = parse("[Sub] Show - 01 [1080p] [20240229]", true).unwrap();
    assert_eq!(
        hash_like_date.numbering,
        Some(Numbering::Absolute {
            episodes: vec![1],
            special_episode: None,
        })
    );
    assert_eq!(
        release_hash("[Sub] Show - 01 [1080p] [20240229]"),
        Some("20240229")
    );
}
