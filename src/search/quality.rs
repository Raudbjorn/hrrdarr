//! Names one defined quality from the words of a release or file name.
//! Independently written from release naming conventions; every returned name exists in
//! `quality_definitions` for its domain.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    WebDl,
    WebRip,
    Bluray,
    /// A re-encode from a disc release. Without a resolution it is standard definition.
    BlurayRip,
    Disc,
    Remux,
    Hdtv,
    Sdtv,
    RawHd,
    Dvd,
    DvdR,
    DvdScreener,
    Regional,
    Cam,
    Telesync,
    Telecine,
    Workprint,
}
use Source::*;

/// Words that name a source wherever they appear after the title.
const SOURCES: &[(&str, Source)] = &[
    ("web-dl", WebDl),
    ("webdl", WebDl),
    ("web-rip", WebRip),
    ("webrip", WebRip),
    ("bluray", Bluray),
    ("blu-ray", Bluray),
    ("bdrip", BlurayRip),
    ("brrip", BlurayRip),
    ("br-disk", Disc),
    ("brdisk", Disc),
    ("bdmv", Disc),
    ("remux", Remux),
    ("hdtv", Hdtv),
    ("sdtv", Sdtv),
    ("pdtv", Sdtv),
    ("dsr", Sdtv),
    ("dsrip", Sdtv),
    ("tvrip", Sdtv),
    ("raw-hd", RawHd),
    ("rawhd", RawHd),
    ("dvdrip", Dvd),
    ("dvd-r", DvdR),
    ("dvdr", DvdR),
    ("dvd5", DvdR),
    ("dvd9", DvdR),
    ("dvdscr", DvdScreener),
    ("camrip", Cam),
    ("hdcam", Cam),
    ("telesync", Telesync),
    ("hdts", Telesync),
    ("telecine", Telecine),
    ("hdtc", Telecine),
    ("workprint", Workprint),
];
/// Words that are also ordinary title words. They count only when no other source is named.
const WEAK_SOURCES: &[(&str, Source)] = &[
    ("web", WebDl),
    ("dvd", Dvd),
    ("scr", DvdScreener),
    ("r5", Regional),
    ("cam", Cam),
    ("ts", Telesync),
    ("tc", Telecine),
    ("wp", Workprint),
];
/// Sources a title word cannot be mistaken for, so they may also end a missing title.
const TITLE_ENDS: &[&str] = &[
    "web-dl", "webdl", "web-rip", "webrip", "bluray", "blu-ray", "bdrip", "brrip", "br-disk",
    "hdtv", "sdtv", "pdtv", "dvdrip", "dvdscr", "hdcam", "hdts",
];

fn resolution(word: &str) -> Option<i64> {
    match word {
        "360p" | "480p" | "480i" | "540p" | "640x480" | "848x480" => Some(480),
        "576p" | "576i" => Some(576),
        "720p" | "960p" | "1280x720" => Some(720),
        "1080p" | "1080i" | "1440p" | "1920x1080" | "fhd" | "4kto1080p" => Some(1080),
        "2160p" | "3840x2160" => Some(2160),
        _ => None,
    }
}
/// The entry whose word is the whole token, or is joined to the rest by a hyphen as in
/// `WEB-DL-GROUP` and `Bluray-1080p`. The longest word wins, so `web-dl` is never `web`.
fn leading(token: &str, words: &[(&str, Source)]) -> Option<(Source, usize)> {
    words
        .iter()
        .filter(|(word, _)| {
            token
                .strip_prefix(word)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
        })
        .max_by_key(|(word, _)| word.len())
        .map(|(word, source)| (*source, word.len()))
}
/// Resolution written alone, before a group (`1080p-GROUP`) or after a source (`HDTV-720p`).
fn token_resolution(token: &str) -> Option<i64> {
    let rest = leading(token, SOURCES)
        .or_else(|| leading(token, WEAK_SOURCES))
        .map_or(token, |(_, len)| token[len..].trim_start_matches('-'));
    resolution(rest.split('-').next().unwrap_or(rest))
}

/// Whether a lowercase token starts the technical part of a name.
pub(super) fn is_technical(token: &str) -> bool {
    token_resolution(token).is_some()
        || TITLE_ENDS.iter().any(|word| {
            token
                .strip_prefix(word)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
        })
}

/// `tokens` are the lowercase words of the whole name; those from `technical` on follow the
/// title and numbering. Contradictory facts are an error, absent facts are `None`.
pub(super) fn name(
    tokens: &[String],
    technical: usize,
    tv: bool,
) -> Result<Option<String>, &'static str> {
    let mut height = None;
    for found in tokens.iter().filter_map(|token| token_resolution(token)) {
        if height.is_some_and(|known| known != found) {
            return Err("ambiguous_quality");
        }
        height = Some(found);
    }
    let tail = &tokens[technical.min(tokens.len())..];
    // The last word of a name can carry its group, as in `MPEG2-GROUP`.
    let has = |word: &str| {
        tail.iter().any(|token| {
            token
                .strip_prefix(word)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
        })
    };
    let mut sources = Vec::new();
    let mut remux = false;
    for (index, token) in tokens.iter().enumerate() {
        if index < technical && !is_technical(token) {
            continue;
        }
        match leading(token, SOURCES) {
            Some((Remux, _)) => remux = true,
            Some((source, _)) if !sources.contains(&source) => sources.push(source),
            _ => {}
        }
    }
    // A rip names the disc it came from, so naming both is not a contradiction.
    if sources.contains(&BlurayRip) {
        sources.retain(|source| *source != Bluray);
    }
    if sources.is_empty() && !remux {
        for token in tail {
            if let Some((source, _)) = leading(token, WEAK_SOURCES)
                // Television has no theatrical qualities; there these are title words.
                && (!tv || matches!(source, WebDl | Dvd))
                && !sources.contains(&source)
            {
                sources.push(source);
            }
        }
        if sources.len() > 1 {
            return Ok(None);
        }
    }
    if sources.len() > 1 {
        return Err("ambiguous_quality");
    }
    let source = match sources.first() {
        Some(source) => Some(*source),
        None if remux => Some(Bluray),
        None => None,
    };
    let encoded = ["x264", "x265", "h264", "h265", "hevc", "xvid"]
        .iter()
        .any(|codec| has(codec));
    // `COMPLETE.BLURAY` is an untouched disc. A season pack is also called complete, but it
    // names its encoding or resolution.
    let complete = tail.iter().enumerate().any(|(index, token)| {
        token == "complete"
            && tail[index + 1..]
                .iter()
                .take(2)
                .any(|next| matches!(leading(next, SOURCES), Some((Bluray, _))))
    }) && !encoded
        && !remux
        && (!tv || height.is_none());
    // `UHD` and `4K HEVC` name the resolution when nothing else does. Next to another height they
    // describe the disc a release was made from, and `4K` alone is as often a remaster.
    if height.is_none()
        && (tail.iter().any(|token| token == "uhd")
            || tail.windows(2).any(|pair| {
                let codec = |word: &str| matches!(word, "hevc" | "bd" | "h265" | "h266");
                (pair[0] == "4k" && codec(&pair[1])) || (codec(&pair[0]) && pair[1] == "4k")
            }))
    {
        height = Some(2160);
    }
    let sized = |prefix: &str, height: i64| Some(format!("{prefix}-{height}p"));
    let web = |prefix: &str| match height {
        // There is no 576p web quality.
        Some(height) if height >= 720 => sized(prefix, height),
        _ => sized(prefix, 480),
    };
    let television = || match height {
        Some(height) if height >= 720 => sized("HDTV", height),
        _ => Some("SDTV".to_owned()),
    };
    let movie = |name: &str| (!tv).then(|| name.to_owned());
    Ok(match source {
        None => height.and_then(|_| television()),
        Some(Disc) => movie("BR-DISK"),
        Some(Bluray) if complete => movie("BR-DISK"),
        Some(Bluray | BlurayRip) => match height {
            Some(height) if remux && height >= 1080 => Some(if tv {
                format!("Bluray-{height}p Remux")
            } else {
                format!("Remux-{height}p")
            }),
            Some(height) => sized("Bluray", height),
            None if source == Some(BlurayRip) => sized("Bluray", 480),
            None if remux => None,
            None => sized("Bluray", 720),
        },
        Some(WebDl) => web("WEBDL"),
        Some(WebRip) => web("WEBRip"),
        Some(RawHd) => Some("Raw-HD".to_owned()),
        Some(Hdtv) if has("mpeg2") || has("mpeg-2") => Some("Raw-HD".to_owned()),
        Some(Hdtv | Sdtv) => television(),
        Some(DvdR) if !tv => movie("DVD-R"),
        Some(Dvd | DvdR) => Some("DVD".to_owned()),
        Some(DvdScreener) => movie("DVDSCR"),
        Some(Regional) => movie("REGIONAL"),
        Some(Cam) => movie("CAM"),
        Some(Telesync) => movie("TELESYNC"),
        Some(Telecine) => movie("TELECINE"),
        Some(Workprint) => movie("WORKPRINT"),
        Some(Remux) => None,
    })
}

#[cfg(test)]
mod tests {
    use crate::search::parser::parse;

    fn quality(name: &str, tv: bool) -> Option<String> {
        parse(name, tv)
            .unwrap_or_else(|code| panic!("{name}: {code}"))
            .quality_name
    }
    #[test]
    fn television_names_map_to_defined_qualities() {
        for (suffix, expected) in [
            ("1080p.WEB.h264-GRP", Some("WEBDL-1080p")),
            ("720p.AMZN.WEB.H264-GRP", Some("WEBDL-720p")),
            ("1080p.WEB-DL-GRP", Some("WEBDL-1080p")),
            ("1080p.WEB-GRP", Some("WEBDL-1080p")),
            ("576p.WEB-DL.x264-GRP", Some("WEBDL-480p")),
            ("WEBRip.x264-GRP", Some("WEBRip-480p")),
            ("HDTV.x264-GRP", Some("SDTV")),
            ("480p.HDTV.x264-GRP", Some("SDTV")),
            ("SDTV.x264-GRP", Some("SDTV")),
            ("PDTV.XviD-GRP", Some("SDTV")),
            ("DVDRip.XviD-GRP", Some("DVD")),
            ("DVD-R.MPEG2-GRP", Some("DVD")),
            ("1080i.HDTV.H264-GRP", Some("HDTV-1080p")),
            ("1080i.HDTV.MPEG2-GRP", Some("Raw-HD")),
            ("Raw-HD", Some("Raw-HD")),
            ("1080p", Some("HDTV-1080p")),
            ("2160p.HEVC-GRP", Some("HDTV-2160p")),
            ("480p", Some("SDTV")),
            ("BDRip.x264-GRP", Some("Bluray-480p")),
            ("576p.BluRay.x264-GRP", Some("Bluray-576p")),
            ("1080p.BluRay.REMUX.AVC-GRP", Some("Bluray-1080p Remux")),
            ("Bluray-2160p.Remux", Some("Bluray-2160p Remux")),
            // Title words are not sources when a source is named, or in this domain.
            ("The.Web.1080p.HDTV.x264-GRP", Some("HDTV-1080p")),
            ("Cam.1080p.WEB-DL", Some("WEBDL-1080p")),
            ("Cam.720p", Some("HDTV-720p")),
            // A group is not a source, and untouched discs have no television quality.
            ("x264-WEB", None),
            ("COMPLETE.BLURAY-GRP", None),
            ("", None),
        ] {
            assert_eq!(
                quality(&format!("Harbor.S01E02.{suffix}"), true).as_deref(),
                expected,
                "{suffix}"
            );
        }
        assert_eq!(
            quality("Harbor - S01E01 - Pilot [Bluray-1080p]", true).as_deref(),
            Some("Bluray-1080p")
        );
        assert_eq!(
            quality("Harbor.S01.COMPLETE.1080p.BluRay.x264-GRP", true).as_deref(),
            Some("Bluray-1080p")
        );
    }
    #[test]
    fn movie_names_map_to_defined_qualities() {
        for (suffix, expected) in [
            ("1080p.WEB.h264-GRP", Some("WEBDL-1080p")),
            ("DVDRip.XviD-GRP", Some("DVD")),
            ("DVD9-GRP", Some("DVD-R")),
            ("DVDSCR.XviD-GRP", Some("DVDSCR")),
            ("R5.XviD-GRP", Some("REGIONAL")),
            ("CAM.x264-GRP", Some("CAM")),
            ("1080p.HDCAM.x264-GRP", Some("CAM")),
            ("TS.x264-GRP", Some("TELESYNC")),
            ("HDTS.720p.x264-GRP", Some("TELESYNC")),
            ("HDTC.x264-GRP", Some("TELECINE")),
            ("WORKPRINT.x264-GRP", Some("WORKPRINT")),
            ("COMPLETE.BLURAY-GRP", Some("BR-DISK")),
            ("COMPLETE.UHD.BLURAY-GRP", Some("BR-DISK")),
            ("1080p.BluRay.x264-GRP", Some("Bluray-1080p")),
            ("BluRay.BDRip.720p-GRP", Some("Bluray-720p")),
            ("2160p.UHD.BluRay.REMUX.HEVC-GRP", Some("Remux-2160p")),
            ("Remux-1080p", Some("Remux-1080p")),
            ("1080p.x264-GRP", Some("HDTV-1080p")),
            ("x264-GRP", None),
            ("UHD.BluRay.HEVC-GRP", Some("Bluray-2160p")),
            ("4K.HEVC.WEB-DL-GRP", Some("WEBDL-2160p")),
            ("1080p.UHD.BluRay.x265-GRP", Some("Bluray-1080p")),
            ("4K.Remaster.BluRay-GRP", Some("Bluray-720p")),
            ("1920x1080.WEB-DL-GRP", Some("WEBDL-1080p")),
        ] {
            assert_eq!(
                quality(&format!("Harbor.2020.{suffix}"), false).as_deref(),
                expected,
                "{suffix}"
            );
        }
        assert_eq!(
            quality("Harbor (2010) [WEBDL-1080p][EAC3 5.1][x264]-GRP", false).as_deref(),
            Some("WEBDL-1080p")
        );
        // Words before the year belong to the title.
        assert_eq!(quality("The.Web.2020.x264", false), None);
        assert!(parse("Harbor.2020.1080p.WEB-DL.HDTV", false).is_err());
    }
    #[test]
    fn every_name_is_defined_for_its_domain() {
        let definitions = include_str!("../../migrations/0004_quality_definitions.sql");
        for (tv, stem, media) in [
            (true, "Harbor.S01E02", "tv"),
            (false, "Harbor.2020", "movies"),
        ] {
            for source in super::SOURCES.iter().chain(super::WEAK_SOURCES) {
                for height in ["", "480p", "576p", "720p", "1080p", "2160p"] {
                    for extra in ["", "remux", "mpeg2", "complete"] {
                        let title = format!("{stem}.{extra}.{}.{height}", source.0);
                        let Some(name) = quality(&title, tv) else {
                            continue;
                        };
                        assert!(
                            definitions.lines().any(|line| {
                                line.starts_with(&format!("('{media}',"))
                                    && line.contains(&format!(",'{name}',"))
                            }),
                            "{title}: {name}"
                        );
                    }
                }
            }
        }
    }
}
