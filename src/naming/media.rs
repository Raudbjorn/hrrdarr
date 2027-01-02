//! Names for the technical facts of a media file, as `{MediaInfo …}` tokens write them.
//! The labels follow the examples and notes that the upstream settings pages publish.
use serde::Deserialize;

/// Facts of one file, read from its stored media info.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MediaNamingFacts {
    video_format: String,
    video_codec_id: String,
    bit_depth: Option<i64>,
    views: Option<i64>,
    dynamic_range: String,
    dynamic_range_type: String,
    audio_format: String,
    audio_codec_id: String,
    audio_profile: String,
    channels: String,
    audio_languages: Vec<String>,
    subtitle_languages: Vec<String>,
}
/// The stored fields that names use. The others are ignored.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Stored {
    video_format: Option<String>,
    video_codec_id: Option<String>,
    video_bit_depth: Option<i64>,
    video_multi_view_count: Option<i64>,
    video_dynamic_range: Option<String>,
    video_dynamic_range_type: Option<String>,
    audio_format: Option<String>,
    audio_codec_id: Option<String>,
    audio_profile: Option<String>,
    audio_channels: Option<f64>,
    audio_languages: Option<String>,
    known_audio_languages: Option<Vec<String>>,
    audio_streams: Option<Vec<StoredStream>>,
    subtitles: Option<String>,
    subtitle_streams: Option<Vec<StoredStream>>,
}
#[derive(Default, Deserialize)]
#[serde(default)]
struct StoredStream {
    language: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum MediaToken {
    VideoCodec,
    VideoBitDepth,
    VideoDynamicRange,
    VideoDynamicRangeType,
    AudioCodec,
    AudioChannels,
    /// Leaves out English when it is the only language.
    AudioLanguages(LanguageFilter),
    AudioLanguagesAll(LanguageFilter),
    SubtitleLanguages(LanguageFilter),
    Simple,
    Full(LanguageFilter),
    ThreeD,
}
impl MediaToken {
    pub(super) fn filter_mut(&mut self) -> Option<&mut LanguageFilter> {
        match self {
            Self::AudioLanguages(f)
            | Self::AudioLanguagesAll(f)
            | Self::SubtitleLanguages(f)
            | Self::Full(f) => Some(f),
            _ => None,
        }
    }
    pub(super) fn value(&self, facts: &MediaNamingFacts, release: Option<&str>) -> String {
        let release = release.unwrap_or_default();
        let simple = || joined([facts.video_codec(release), facts.audio_codec()]);
        match self {
            Self::VideoCodec => facts.video_codec(release),
            Self::VideoBitDepth => facts
                .bit_depth
                .filter(|depth| *depth > 0)
                .map(|depth| depth.to_string())
                .unwrap_or_default(),
            Self::VideoDynamicRange => facts.dynamic_range.clone(),
            Self::VideoDynamicRangeType => facts.dynamic_range_type.clone(),
            Self::AudioCodec => facts.audio_codec(),
            Self::AudioChannels => facts.channels.clone(),
            Self::AudioLanguages(filter) => filter.write(facts.foreign_audio()),
            Self::AudioLanguagesAll(filter) => filter.write(&facts.audio_languages),
            Self::SubtitleLanguages(filter) => filter.write(&facts.subtitle_languages),
            Self::Simple => simple(),
            Self::Full(filter) => joined([
                simple(),
                filter.write(facts.foreign_audio()),
                filter.write(&facts.subtitle_languages),
            ]),
            Self::ThreeD => (if facts
                .views
                .map_or_else(|| has_word(release, "3d"), |n| n > 1)
            {
                "3D"
            } else {
                ""
            })
            .into(),
        }
    }
}
fn joined<const N: usize>(parts: [String; N]) -> String {
    parts
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}
fn has_word(text: &str, word: &str) -> bool {
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|part| part.eq_ignore_ascii_case(word))
}

/// `EN+DE` keeps these languages, `-DE` leaves one out, and a final `+` shows `--` for the rest.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct LanguageFilter {
    only: Vec<String>,
    except: Vec<String>,
    show_rest: bool,
    /// The token already carries its own bracket.
    pub(super) plain: bool,
}
impl LanguageFilter {
    pub(super) const ANY: Self = Self {
        only: Vec::new(),
        except: Vec::new(),
        show_rest: false,
        plain: false,
    };
    pub(super) fn read(text: &str) -> Option<Self> {
        let mut filter = Self::default();
        let mut rest = match text.strip_suffix('+') {
            Some(list) => {
                filter.show_rest = true;
                list
            }
            None => text,
        };
        let mut excluded = false;
        if let Some(list) = rest.strip_prefix('-') {
            excluded = true;
            rest = list;
        }
        loop {
            let end = rest.find(['+', '-']).unwrap_or(rest.len());
            let name = &rest[..end];
            if !matches!(name.len(), 2 | 3) || !name.bytes().all(|b| b.is_ascii_alphabetic()) {
                return None;
            }
            let list = if excluded {
                &mut filter.except
            } else {
                &mut filter.only
            };
            list.push(short_code(name));
            if end == rest.len() {
                return Some(filter);
            }
            excluded = rest.as_bytes()[end] == b'-';
            rest = &rest[end + 1..];
        }
    }
    fn write(&self, languages: &[String]) -> String {
        let mut shown: Vec<&str> = languages
            .iter()
            .filter(|l| (self.only.is_empty() || self.only.contains(l)) && !self.except.contains(l))
            .map(String::as_str)
            .collect();
        if self.show_rest && shown.len() < languages.len() {
            shown.push("--");
        }
        match shown.join("+") {
            text if text.is_empty() || self.plain => text,
            text => format!("[{text}]"),
        }
    }
}

impl MediaNamingFacts {
    /// Reads the stored JSON of `file_metadata.media_info_json`. `None` when it is malformed.
    pub(crate) fn read(raw: &str) -> Option<Self> {
        let stored: Stored = serde_json::from_str(raw).ok()?;
        // A stream without a language makes the joined list unknown, but the others still count.
        // Legacy movie probes omit `audio_streams` in stored media info and preserve partial known tracks in
        // `known_audio_languages`; check that fallback whenever `audio_languages` is absent.
        let languages = |joined: Option<String>,
                         partial: Option<Vec<String>>,
                         streams: Option<Vec<StoredStream>>| {
            let codes: Vec<String> = match joined {
                Some(text) => text.split('/').map(str::to_owned).collect(),
                None => match partial {
                    Some(known) if !known.is_empty() => known,
                    _ => streams
                        .into_iter()
                        .flatten()
                        .filter_map(|stream| stream.language)
                        .collect(),
                },
            };
            let mut known: Vec<String> = Vec::new();
            for code in codes {
                let code = code.trim();
                // Undetermined, multiple, and no linguistic content name no language.
                if code.is_empty() || matches!(code, "und" | "mul" | "zxx" | "mis") {
                    continue;
                }
                let code = short_code(code);
                if !known.contains(&code) {
                    known.push(code);
                }
            }
            known
        };
        Some(Self {
            video_format: lower(stored.video_format),
            video_codec_id: lower(stored.video_codec_id),
            bit_depth: stored.video_bit_depth,
            views: stored.video_multi_view_count,
            dynamic_range: stored.video_dynamic_range.unwrap_or_default(),
            dynamic_range_type: stored.video_dynamic_range_type.unwrap_or_default(),
            audio_format: lower(stored.audio_format),
            audio_codec_id: lower(stored.audio_codec_id),
            audio_profile: lower(stored.audio_profile),
            channels: stored
                .audio_channels
                .filter(|count| *count > 0.0)
                .map(|count| format!("{count:.1}"))
                .unwrap_or_default(),
            audio_languages: languages(
                stored.audio_languages,
                stored.known_audio_languages,
                stored.audio_streams,
            ),
            subtitle_languages: languages(stored.subtitles, None, stored.subtitle_streams),
        })
    }
    /// The file that the settings page names in its examples.
    pub(super) fn example() -> Self {
        Self {
            video_format: "h264".into(),
            bit_depth: Some(10),
            dynamic_range: "HDR".into(),
            dynamic_range_type: "DV HDR10".into(),
            audio_format: "dts".into(),
            channels: "5.1".into(),
            audio_languages: vec!["EN".into(), "DE".into()],
            subtitle_languages: vec!["DE".into()],
            ..Self::default()
        }
    }
    fn foreign_audio(&self) -> &[String] {
        match self.audio_languages.as_slice() {
            [only] if only == "EN" => &[],
            languages => languages,
        }
    }
    /// The encoder is not measurable, so its name is used only when the release says it.
    fn video_codec(&self, release: &str) -> String {
        let named = |encoder: &'static str, codec: &'static str| {
            if has_word(release, encoder) {
                encoder
            } else {
                codec
            }
        };
        let id = self.video_codec_id.as_str();
        match self.video_format.as_str() {
            "h264" | "avc" => named("x264", "h264"),
            "hevc" | "h265" => named("x265", "h265"),
            "vvc" | "h266" => "h266",
            "av1" => "AV1",
            "vp6" | "vp6f" => "VP6",
            "vp7" => "VP7",
            "vp8" => "VP8",
            "vp9" => "VP9",
            "vc1" => "VC1",
            "wmv1" | "wmv2" | "wmv3" => "WMV",
            "mpeg1video" => "MPEG",
            "mpeg2video" => "MPEG2",
            "mpeg4" if id.contains("xvid") || has_word(release, "xvid") => "XviD",
            "mpeg4" if id.contains("divx") || id.contains("dx50") || has_word(release, "divx") => {
                "DivX"
            }
            "mpeg4" => "MPEG4",
            "msmpeg4v1" | "msmpeg4v2" | "msmpeg4v3" | "msmpeg4" => "DivX",
            other => return other.to_uppercase(),
        }
        .into()
    }
    fn audio_codec(&self) -> String {
        let profile = self.audio_profile.as_str();
        let atmos = profile.contains("atmos");
        match self.audio_format.as_str() {
            "truehd" if atmos => "TrueHD Atmos",
            "truehd" => "TrueHD",
            "eac3" if atmos => "EAC3 Atmos",
            "eac3" => "EAC3",
            "ac3" => "AC3",
            "dts" if profile.contains("dts:x") => "DTS-X",
            "dts" if profile.contains("dts-hd ma") => "DTS-HD MA",
            "dts" if profile.contains("dts-hd hra") => "DTS-HD HRA",
            "dts" if profile.contains("dts-es") => "DTS-ES",
            "dts" if profile.contains("express") => "DTS Express",
            "dts" => "DTS",
            "aac" if profile.contains("he-aac") || self.audio_codec_id.contains("sbr") => "HE-AAC",
            "aac" => "AAC",
            "flac" => "FLAC",
            "alac" => "ALAC",
            "mp2" => "MP2",
            "mp3" | "mp3float" => "MP3",
            "opus" => "Opus",
            "vorbis" => "Vorbis",
            other if other.starts_with("pcm_") => "PCM",
            other if other.starts_with("wma") => "WMA",
            other => return other.to_uppercase(),
        }
        .into()
    }
}
fn lower(text: Option<String>) -> String {
    text.unwrap_or_default().trim().to_lowercase()
}

/// ISO 639-2 codes, bibliographic and terminological, with their two-letter form.
const SHORT_CODES: &[(&str, &str)] = &[
    ("afr", "AF"),
    ("alb", "SQ"),
    ("ara", "AR"),
    ("arm", "HY"),
    ("aze", "AZ"),
    ("baq", "EU"),
    ("bel", "BE"),
    ("ben", "BN"),
    ("bos", "BS"),
    ("bul", "BG"),
    ("bur", "MY"),
    ("cat", "CA"),
    ("ces", "CS"),
    ("chi", "ZH"),
    ("cym", "CY"),
    ("cze", "CS"),
    ("dan", "DA"),
    ("deu", "DE"),
    ("dut", "NL"),
    ("ell", "EL"),
    ("eng", "EN"),
    ("est", "ET"),
    ("eus", "EU"),
    ("fas", "FA"),
    ("fil", "TL"),
    ("fin", "FI"),
    ("fra", "FR"),
    ("fre", "FR"),
    ("geo", "KA"),
    ("ger", "DE"),
    ("gle", "GA"),
    ("glg", "GL"),
    ("gre", "EL"),
    ("guj", "GU"),
    ("heb", "HE"),
    ("hin", "HI"),
    ("hrv", "HR"),
    ("hun", "HU"),
    ("hye", "HY"),
    ("ice", "IS"),
    ("ind", "ID"),
    ("isl", "IS"),
    ("ita", "IT"),
    ("jpn", "JA"),
    ("kan", "KN"),
    ("kat", "KA"),
    ("kaz", "KK"),
    ("khm", "KM"),
    ("kor", "KO"),
    ("lat", "LA"),
    ("lav", "LV"),
    ("lit", "LT"),
    ("mac", "MK"),
    ("mal", "ML"),
    ("mar", "MR"),
    ("may", "MS"),
    ("mkd", "MK"),
    ("mon", "MN"),
    ("msa", "MS"),
    ("mya", "MY"),
    ("nld", "NL"),
    ("nno", "NN"),
    ("nob", "NB"),
    ("nor", "NO"),
    ("pan", "PA"),
    ("per", "FA"),
    ("pol", "PL"),
    ("por", "PT"),
    ("roh", "RM"),
    ("ron", "RO"),
    ("rum", "RO"),
    ("rus", "RU"),
    ("slk", "SK"),
    ("slo", "SK"),
    ("slv", "SL"),
    ("spa", "ES"),
    ("sqi", "SQ"),
    ("srp", "SR"),
    ("swe", "SV"),
    ("tam", "TA"),
    ("tel", "TE"),
    ("tgl", "TL"),
    ("tha", "TH"),
    ("tur", "TR"),
    ("ukr", "UK"),
    ("urd", "UR"),
    ("uzb", "UZ"),
    ("vie", "VI"),
    ("wel", "CY"),
    ("zho", "ZH"),
];
/// `eng` and `en-US` as `EN`. A code without a two-letter form stays as it is.
fn short_code(code: &str) -> String {
    let base = code.split(['-', '_']).next().unwrap_or(code);
    SHORT_CODES
        .iter()
        .find(|(long, _)| long.eq_ignore_ascii_case(base))
        .map_or_else(|| base.to_uppercase(), |(_, short)| (*short).to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(value: serde_json::Value) -> MediaNamingFacts {
        MediaNamingFacts::read(&value.to_string()).unwrap()
    }

    #[test]
    fn codecs_use_the_names_people_know() {
        for (format, id, release, expected) in [
            ("h264", "", "Show.S01E01.x264-GRP", "x264"),
            ("h264", "", "Show.S01E01.H.264-GRP", "h264"),
            ("hevc", "", "Show.S01E01.X265-GRP", "x265"),
            ("hevc", "", "", "h265"),
            ("av1", "", "", "AV1"),
            ("mpeg4", "XVID", "", "XviD"),
            ("mpeg4", "DX50", "", "DivX"),
            ("mpeg4", "mp4v", "", "MPEG4"),
            ("prores", "", "", "PRORES"),
            ("", "", "Show.x264", ""),
        ] {
            let facts = facts(serde_json::json!({"video_format": format, "video_codec_id": id}));
            assert_eq!(facts.video_codec(release), expected, "{format} {release}");
        }
        for (format, profile, expected) in [
            ("truehd", "Dolby TrueHD + Dolby Atmos", "TrueHD Atmos"),
            ("eac3", "Dolby Digital Plus + Dolby Atmos", "EAC3 Atmos"),
            ("eac3", "", "EAC3"),
            ("dts", "DTS-HD MA + DTS:X IMAX", "DTS-X"),
            ("dts", "DTS-HD MA", "DTS-HD MA"),
            ("dts", "DTS", "DTS"),
            ("aac", "LC", "AAC"),
            ("aac", "HE-AACv2", "HE-AAC"),
            ("pcm_s24le", "", "PCM"),
        ] {
            let facts =
                facts(serde_json::json!({"audio_format": format, "audio_profile": profile}));
            assert_eq!(facts.audio_codec(), expected, "{format} {profile}");
        }
    }

    #[test]
    fn languages_follow_the_documented_filters() {
        let write = |token: fn(LanguageFilter) -> MediaToken, filter: &str, languages: &str| {
            let filter = if filter.is_empty() {
                LanguageFilter::default()
            } else {
                LanguageFilter::read(filter).unwrap()
            };
            let facts =
                facts(serde_json::json!({"audio_languages": languages, "subtitles": languages}));
            token(filter).value(&facts, None)
        };
        use MediaToken::*;
        for (filter, languages, expected) in [
            ("", "eng/ger/eng", "[EN+DE]"),
            ("", "und/eng", "[EN]"),
            ("", "", ""),
            ("EN+DE", "eng/fre/deu", "[EN+DE]"),
            ("-DE", "eng/ger", "[EN]"),
            ("-DE-FR", "eng/ger/fra", "[EN]"),
            ("EN+", "eng", "[EN]"),
            ("EN+", "eng/ger", "[EN+--]"),
            ("EN+", "ger", "[--]"),
            ("ger", "eng/ger", "[DE]"),
            ("JA", "eng", ""),
        ] {
            assert_eq!(
                write(SubtitleLanguages, filter, languages),
                expected,
                "{filter} {languages}"
            );
        }
        assert_eq!(write(AudioLanguages, "", "eng"), "");
        assert_eq!(write(AudioLanguagesAll, "", "eng"), "[EN]");
        for bad in ["+", "-", "--DE", "EN++DE", "E", "ENGL", "EN DE", "E1"] {
            assert_eq!(LanguageFilter::read(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_stream_without_a_language_does_not_hide_the_others() {
        let tv = facts(serde_json::json!({
            "audio_languages": null,
            "audio_streams": [{"language": null}, {"language": "jpn"}],
        }));
        assert_eq!(tv.audio_languages, ["JA"]);
        // Legacy movie probes omit audio_streams and retain partial track languages in known_audio_languages.
        let movie = facts(serde_json::json!({
            "audio_languages": null,
            "known_audio_languages": ["eng"],
        }));
        assert_eq!(movie.audio_languages, ["EN"]);
        assert_eq!(
            MediaToken::AudioLanguagesAll(LanguageFilter::ANY).value(&movie, None),
            "[EN]"
        );
        assert!(MediaNamingFacts::read("7").is_none());
        assert_eq!(
            MediaNamingFacts::read("{}"),
            Some(MediaNamingFacts::default())
        );
    }

    #[test]
    fn measured_views_take_precedence_over_release_name_fallback() {
        for (count, expected) in [(1, ""), (2, "3D")] {
            let views = facts(serde_json::json!({"video_multi_view_count":count}));
            assert_eq!(MediaToken::ThreeD.value(&views, Some("Film.3D")), expected);
        }
        let value = |release| MediaToken::ThreeD.value(&MediaNamingFacts::default(), release);
        assert_eq!(value(Some("Film.2013.3D.1080p.BluRay")), "3D");
        assert_eq!(value(Some("Film.2013.1080p.BluRay-3Dfx")), "");
        assert_eq!(value(None), "");
    }
}
