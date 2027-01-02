//! Clean-room interface language catalog and V3 localization projection.
//!
//! Supported interface languages match the display locale families exposed in UI settings.
//! Every non-English pack translates the agreed canonical V3 keys and primary UI chrome,
//! while untranslated strings fall back to English.
use crate::api::MediaDomain;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{collections::BTreeMap, sync::OnceLock};

/// Supported UI languages for native `/api/v1/config/ui` and V3 `/api/v3/localization`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, ts_rs::TS)]
pub enum InterfaceLanguage {
    #[serde(rename = "en")]
    En,
    #[serde(rename = "is")]
    Is,
    #[serde(rename = "da")]
    Da,
    #[serde(rename = "nb")]
    Nb,
    #[serde(rename = "sv")]
    Sv,
    #[serde(rename = "fi")]
    Fi,
    #[serde(rename = "de")]
    De,
    #[serde(rename = "es")]
    Es,
    #[serde(rename = "fr")]
    Fr,
    #[serde(rename = "it")]
    It,
    #[serde(rename = "nl")]
    Nl,
    #[serde(rename = "pl")]
    Pl,
    #[serde(rename = "pt-br")]
    PtBr,
    #[serde(rename = "ja")]
    Ja,
    #[serde(rename = "ko")]
    Ko,
    #[serde(rename = "zh-cn")]
    ZhCn,
}

impl InterfaceLanguage {
    pub const COUNT: usize = 16;

    pub const ALL: &'static [Self] = &[
        Self::En,
        Self::Is,
        Self::Da,
        Self::Nb,
        Self::Sv,
        Self::Fi,
        Self::De,
        Self::Es,
        Self::Fr,
        Self::It,
        Self::Nl,
        Self::Pl,
        Self::PtBr,
        Self::Ja,
        Self::Ko,
        Self::ZhCn,
    ];

    const fn index(self) -> usize {
        match self {
            Self::En => 0,
            Self::Is => 1,
            Self::Da => 2,
            Self::Nb => 3,
            Self::Sv => 4,
            Self::Fi => 5,
            Self::De => 6,
            Self::Es => 7,
            Self::Fr => 8,
            Self::It => 9,
            Self::Nl => 10,
            Self::Pl => 11,
            Self::PtBr => 12,
            Self::Ja => 13,
            Self::Ko => 14,
            Self::ZhCn => 15,
        }
    }

    /// Lowercase BCP-47 language tag used by native settings, `html[lang]`, and V3 `identifier`.
    pub const fn code(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::Is => "is",
            Self::Da => "da",
            Self::Nb => "nb",
            Self::Sv => "sv",
            Self::Fi => "fi",
            Self::De => "de",
            Self::Es => "es",
            Self::Fr => "fr",
            Self::It => "it",
            Self::Nl => "nl",
            Self::Pl => "pl",
            Self::PtBr => "pt-br",
            Self::Ja => "ja",
            Self::Ko => "ko",
            Self::ZhCn => "zh-cn",
        }
    }

    /// Default `xx-YY` display locale paired with this interface language.
    pub const fn default_locale(self) -> &'static str {
        match self {
            Self::En => "en-US",
            Self::Is => "is-IS",
            Self::Da => "da-DK",
            Self::Nb => "nb-NO",
            Self::Sv => "sv-SE",
            Self::Fi => "fi-FI",
            Self::De => "de-DE",
            Self::Es => "es-ES",
            Self::Fr => "fr-FR",
            Self::It => "it-IT",
            Self::Nl => "nl-NL",
            Self::Pl => "pl-PL",
            Self::PtBr => "pt-BR",
            Self::Ja => "ja-JP",
            Self::Ko => "ko-KR",
            Self::ZhCn => "zh-CN",
        }
    }

    pub fn from_code(code: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|lang| lang.code().eq_ignore_ascii_case(code))
    }

    /// Domain-specific V3 integer language ID for `GET /api/v3/config/ui`.
    pub fn v3_id(self, domain: MediaDomain) -> Option<i32> {
        crate::languages::iso_language_id(domain, self.code())
    }

    /// Resolve a domain-specific V3 integer `uiLanguage` ID back to a supported interface language.
    pub fn from_v3_id(domain: MediaDomain, id: i32) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|lang| lang.v3_id(domain) == Some(id))
    }
}

/// Agreed canonical V3 localization keys guaranteed on both `/sonarr/api/v3/localization`
/// and `/radarr/api/v3/localization`, paired with their clean-room English labels.
pub const CANONICAL_V3_KEYS: &[(&str, &str)] = &[
    // Navigation and sections (44)
    ("Activity", "Activity"),
    ("AutoTagging", "Auto tagging"),
    ("Backup", "Backup"),
    ("Blocklist", "Blocklist"),
    ("Calendar", "Calendar"),
    ("Collections", "Collections"),
    ("Connect", "Connect"),
    ("CustomFormats", "Custom formats"),
    ("Cutoff", "Cutoff"),
    ("CutoffUnmet", "Cutoff unmet"),
    ("Discover", "Discover movies"),
    ("DownloadClients", "Download clients"),
    ("Events", "Events"),
    ("General", "General"),
    ("Health", "Health"),
    ("History", "History"),
    ("ImportExisting", "Import existing"),
    ("ImportLists", "Import lists"),
    ("Indexers", "Indexers"),
    ("Library", "Library"),
    ("Logs", "Application logs"),
    ("MediaManagement", "Media management"),
    ("Metadata", "Metadata"),
    ("Missing", "Missing"),
    ("Movies", "Movies"),
    ("Naming", "Naming"),
    ("Notifications", "Notifications"),
    ("Profiles", "Profiles"),
    ("Providers", "Providers"),
    ("Quality", "Quality"),
    ("Queue", "Queue"),
    ("RootFolders", "Root folders"),
    ("Rss", "RSS"),
    ("Series", "Series"),
    ("Settings", "Settings"),
    ("Statistics", "Statistics"),
    ("Status", "Status"),
    ("System", "System"),
    ("Tags", "Tags"),
    ("Tasks", "Tasks"),
    ("Ui", "UI settings"),
    ("UpdateLogs", "Update logs"),
    ("Updates", "Updates"),
    ("Wanted", "Wanted"),
    // Actions and controls (35)
    ("Actions", "Actions"),
    ("Add", "Add"),
    ("Apply", "Apply"),
    ("ApplyTags", "Apply tags"),
    ("Cancel", "Cancel"),
    ("Clear", "Clear"),
    ("Close", "Close"),
    ("Delete", "Delete"),
    ("Download", "Download"),
    ("Edit", "Edit"),
    ("Export", "Export"),
    ("Filter", "Filter"),
    ("Grab", "Grab"),
    ("Import", "Import"),
    ("ManualImport", "Manual import"),
    ("Monitor", "Monitor"),
    ("Ok", "OK"),
    ("Preview", "Preview"),
    ("Refresh", "Refresh"),
    ("Remove", "Remove"),
    ("Rename", "Rename"),
    ("Rescan", "Rescan"),
    ("Reset", "Reset"),
    ("Restore", "Restore"),
    ("Save", "Save"),
    ("Scan", "Scan"),
    ("Search", "Search"),
    ("SelectAll", "Select all"),
    ("Sort", "Sort"),
    ("Sync", "Sync"),
    ("Test", "Test"),
    ("TestAll", "Test all"),
    ("Unmonitor", "Unmonitor"),
    ("Update", "Update"),
    ("View", "View"),
    // Shared domain, metadata, policy and display fields (59)
    ("All", "All"),
    ("Audio", "Audio"),
    ("Certification", "Certification"),
    ("DateAdded", "Date added"),
    ("DelayProfiles", "Delay profiles"),
    ("DeleteFiles", "Delete files"),
    ("Details", "Details"),
    ("DiskSpace", "Disk space"),
    ("Enabled", "Enabled"),
    ("Exclusions", "Exclusions"),
    ("Files", "Files"),
    ("Filters", "Filters"),
    ("Folder", "Folder"),
    ("Genres", "Genres"),
    ("Host", "Host"),
    ("InteractiveImport", "Interactive import"),
    ("InteractiveSearch", "Interactive search"),
    ("Language", "Language"),
    ("Languages", "Languages"),
    ("Locale", "Locale"),
    ("LogFiles", "Log files"),
    ("MediaInfo", "Media info"),
    ("Monitored", "Monitored"),
    ("Name", "Name"),
    ("No", "No"),
    ("None", "None"),
    ("Overview", "Overview"),
    ("Path", "Path"),
    ("Pending", "Pending"),
    ("Posters", "Posters"),
    ("Priority", "Priority"),
    ("Progress", "Progress"),
    ("Protocol", "Protocol"),
    ("QualityDefinitions", "Quality definitions"),
    ("QualityProfile", "Quality profile"),
    ("QualityProfiles", "Quality profiles"),
    ("Rating", "Rating"),
    ("Ratings", "Ratings"),
    ("RecycleBin", "Recycle bin"),
    ("Release", "Release"),
    ("ReleaseGroup", "Release group"),
    ("ReleaseProfiles", "Release profiles"),
    ("Releases", "Releases"),
    ("RemotePathMappings", "Remote path mappings"),
    ("Retention", "Retention"),
    ("RootFolder", "Root folder"),
    ("Runtime", "Runtime"),
    ("Size", "Size"),
    ("Source", "Source"),
    ("Subtitles", "Subtitles"),
    ("Table", "Table"),
    ("Tag", "Tag"),
    ("Theme", "Theme"),
    ("TimeZone", "Time zone"),
    ("Title", "Title"),
    ("Unmonitored", "Unmonitored"),
    ("Upgrade", "Upgrade"),
    ("Year", "Year"),
    ("Yes", "Yes"),
    // TV domain terms (13)
    ("AddSeries", "Add series"),
    ("AirDate", "Air date"),
    ("Episode", "Episode"),
    ("EpisodeFile", "Episode file"),
    ("Episodes", "Episodes"),
    ("Network", "Network"),
    ("NextAiring", "Next airing"),
    ("PreviousAiring", "Previous airing"),
    ("Season", "Season"),
    ("SeasonPass", "Season pass"),
    ("Seasons", "Seasons"),
    ("SeriesType", "Series type"),
    ("Specials", "Specials"),
    // Movie domain terms (17)
    ("AddMovie", "Add movie"),
    ("AlternateTitles", "Alternate titles"),
    ("Available", "Available"),
    ("Cast", "Cast"),
    ("Collection", "Collection"),
    ("Crew", "Crew"),
    ("DigitalRelease", "Digital release"),
    ("Edition", "Edition"),
    ("HasFile", "Has file"),
    ("InCinemas", "In cinemas"),
    ("MinimumAvailability", "Minimum availability"),
    ("Movie", "Movie"),
    ("MovieFile", "Movie file"),
    ("OriginalTitle", "Original title"),
    ("PhysicalRelease", "Physical release"),
    ("ReleaseDate", "Release date"),
    ("Studio", "Studio"),
];

fn raw_catalog(language: InterfaceLanguage) -> Option<&'static str> {
    match language {
        InterfaceLanguage::En => None,
        InterfaceLanguage::Is => Some(include_str!("../frontend/src/lib/is.json")),
        InterfaceLanguage::Da => Some(include_str!("../frontend/src/lib/locales/da.json")),
        InterfaceLanguage::Nb => Some(include_str!("../frontend/src/lib/locales/nb.json")),
        InterfaceLanguage::Sv => Some(include_str!("../frontend/src/lib/locales/sv.json")),
        InterfaceLanguage::Fi => Some(include_str!("../frontend/src/lib/locales/fi.json")),
        InterfaceLanguage::De => Some(include_str!("../frontend/src/lib/locales/de.json")),
        InterfaceLanguage::Es => Some(include_str!("../frontend/src/lib/locales/es.json")),
        InterfaceLanguage::Fr => Some(include_str!("../frontend/src/lib/locales/fr.json")),
        InterfaceLanguage::It => Some(include_str!("../frontend/src/lib/locales/it.json")),
        InterfaceLanguage::Nl => Some(include_str!("../frontend/src/lib/locales/nl.json")),
        InterfaceLanguage::Pl => Some(include_str!("../frontend/src/lib/locales/pl.json")),
        InterfaceLanguage::PtBr => Some(include_str!("../frontend/src/lib/locales/pt-br.json")),
        InterfaceLanguage::Ja => Some(include_str!("../frontend/src/lib/locales/ja.json")),
        InterfaceLanguage::Ko => Some(include_str!("../frontend/src/lib/locales/ko.json")),
        InterfaceLanguage::ZhCn => Some(include_str!("../frontend/src/lib/locales/zh-cn.json")),
    }
}

fn parse_dictionary(language: InterfaceLanguage) -> Option<&'static BTreeMap<String, String>> {
    static DICTS: [OnceLock<Option<BTreeMap<String, String>>>; InterfaceLanguage::COUNT] =
        [const { OnceLock::new() }; InterfaceLanguage::COUNT];
    DICTS[language.index()]
        .get_or_init(|| {
            let raw = raw_catalog(language)?;
            Some(
                serde_json::from_str(raw)
                    .expect("embedded localization catalog JSON must be valid"),
            )
        })
        .as_ref()
}

fn derived_v3_key(label: &str) -> Option<String> {
    if !label.starts_with(|c: char| c.is_ascii_uppercase())
        || label.split_whitespace().count() > 5
        || !label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b' ')
    {
        return None;
    }
    let mut key = String::with_capacity(label.len());
    for word in label.split_whitespace() {
        key.push((word.as_bytes()[0] as char).to_ascii_uppercase());
        key.push_str(&word[1..]);
    }
    Some(key)
}

fn english_v3_catalog() -> &'static BTreeMap<String, String> {
    static ENGLISH: OnceLock<BTreeMap<String, String>> = OnceLock::new();
    ENGLISH.get_or_init(|| {
        let mut entries = BTreeMap::new();
        for &(key, english) in CANONICAL_V3_KEYS {
            entries.insert(key.to_owned(), english.to_owned());
        }
        // Preserve canonical wire spellings when several native labels normalize to one key.
        if let Some(native) = parse_dictionary(InterfaceLanguage::Is) {
            for label in native.keys() {
                if let Some(key) = derived_v3_key(label) {
                    entries.entry(key).or_insert_with(|| label.clone());
                }
            }
        }
        entries
    })
}

fn build_v3_strings(language: InterfaceLanguage) -> Map<String, Value> {
    let dict = parse_dictionary(language);
    english_v3_catalog()
        .iter()
        .map(|(key, english)| {
            let localized = dict
                .and_then(|table| table.get(english))
                .filter(|value| !value.is_empty())
                .map_or(english.as_str(), String::as_str);
            (key.clone(), Value::String(localized.to_owned()))
        })
        .collect()
}

/// Cached V3 localization string map for `language`, with automatic English fallback.
pub fn v3_strings(language: InterfaceLanguage) -> &'static Map<String, Value> {
    static CACHES: [OnceLock<Map<String, Value>>; InterfaceLanguage::COUNT] =
        [const { OnceLock::new() }; InterfaceLanguage::COUNT];
    CACHES[language.index()].get_or_init(|| build_v3_strings(language))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn all_interface_languages_round_trip_codes_and_domain_v3_ids() {
        assert_eq!(InterfaceLanguage::ALL.len(), InterfaceLanguage::COUNT);
        for domain in [MediaDomain::Tv, MediaDomain::Movies] {
            let mut seen_ids = BTreeSet::new();
            for &lang in InterfaceLanguage::ALL {
                assert_eq!(InterfaceLanguage::from_code(lang.code()), Some(lang));
                assert_eq!(
                    InterfaceLanguage::from_code(&lang.code().to_ascii_uppercase()),
                    Some(lang)
                );
                let id = lang.v3_id(domain).unwrap_or_else(|| {
                    panic!("missing V3 language id for {} in {domain:?}", lang.code())
                });
                assert!(
                    seen_ids.insert(id),
                    "duplicate V3 language id {id} in {domain:?}"
                );
                assert_eq!(InterfaceLanguage::from_v3_id(domain, id), Some(lang));
            }
        }
        // Brazilian Portuguese has distinct V3 IDs per domain (TV=33, Movies=30).
        assert_eq!(InterfaceLanguage::PtBr.v3_id(MediaDomain::Tv), Some(33));
        assert_eq!(InterfaceLanguage::PtBr.v3_id(MediaDomain::Movies), Some(30));
        assert_eq!(InterfaceLanguage::from_v3_id(MediaDomain::Tv, 30), None);
        assert_eq!(InterfaceLanguage::from_v3_id(MediaDomain::Movies, 33), None);
        assert_eq!(InterfaceLanguage::from_v3_id(MediaDomain::Tv, 999), None);
    }

    #[test]
    fn canonical_keys_are_unique_translated_in_every_pack_and_fall_back_to_english() {
        let mut canonical_keys = BTreeSet::new();
        for &(key, english) in CANONICAL_V3_KEYS {
            assert!(canonical_keys.insert(key), "duplicate canonical key {key}");
            assert!(!english.is_empty(), "empty English label for {key}");
        }
        let english = v3_strings(InterfaceLanguage::En);
        assert!(
            english.len() > CANONICAL_V3_KEYS.len(),
            "derived short labels should remain present alongside canonical keys"
        );
        let english_keys: BTreeSet<&str> = english.keys().map(String::as_str).collect();
        for &lang in InterfaceLanguage::ALL {
            let map = v3_strings(lang);
            let keys: BTreeSet<&str> = map.keys().map(String::as_str).collect();
            assert_eq!(keys, english_keys, "key set mismatch for {}", lang.code());
            for &(key, en_label) in CANONICAL_V3_KEYS {
                let value = map
                    .get(key)
                    .and_then(Value::as_str)
                    .unwrap_or_else(|| panic!("missing {key} for {}", lang.code()));
                assert!(!value.trim().is_empty(), "blank {key} for {}", lang.code());
                if lang == InterfaceLanguage::En {
                    assert_eq!(value, en_label);
                } else {
                    let dict = parse_dictionary(lang).expect("non-English dictionary");
                    assert_eq!(
                        dict.get(en_label).map(String::as_str),
                        Some(value),
                        "canonical key {key} ({en_label}) missing from {} dictionary",
                        lang.code()
                    );
                }
            }
            if lang != InterfaceLanguage::En {
                // Verify real translation on core chrome keys.
                assert_ne!(map["Settings"], "Settings", "{}", lang.code());
                assert_ne!(map["Library"], "Library", "{}", lang.code());
                assert_ne!(map["Save"], "Save", "{}", lang.code());
            }
        }
        // Verify untranslated derived keys fall back cleanly to English in partial packs.
        let de = v3_strings(InterfaceLanguage::De);
        let de_dict = parse_dictionary(InterfaceLanguage::De).expect("de dictionary");
        let fallback_key = english_v3_catalog()
            .iter()
            .find(|(_, label)| !de_dict.contains_key(*label))
            .expect("expected at least one derived key outside the core pack");
        assert_eq!(de[fallback_key.0], Value::String(fallback_key.1.clone()));
    }
}
