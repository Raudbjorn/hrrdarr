//! Descriptive movie facts from the metadata proxy: original title, overview, ratings and
//! per-language title translations. Each group is sparse: `None` means the source did not supply
//! it and stored values are preserved; `Some` replaces the stored group.
use super::*;
use collections::CollectionRating;

pub const MAX_RATINGS: usize = 16;
pub const MAX_TRANSLATIONS: usize = 64;
const MAX_WIRE_TRANSLATIONS: usize = 256;
pub const MAX_ORIGINAL_TITLE_BYTES: usize = 1024;
pub const MAX_OVERVIEW_BYTES: usize = 65_536;
const MAX_TRANSLATED_TITLE_BYTES: usize = 1024;
const MAX_RATING_SOURCE: usize = 32;
const MAX_RATING_TYPE: usize = 32;
const MAX_VOTES: i64 = 9_007_199_254_740_991;
const MAX_RATING_VALUE: f64 = 100.0;

#[derive(Clone, Debug, Default, Serialize, Deserialize, ts_rs::TS)]
pub struct MovieDescription {
    // Provider-only writer facts. Never accept these from a library API body.
    #[serde(skip)]
    #[ts(skip)]
    pub(crate) kodi_json: Option<String>,
    #[serde(skip)]
    #[ts(skip)]
    pub(crate) regional_certifications_json: Option<String>,
    #[serde(skip)]
    #[ts(skip)]
    pub(crate) localized_plots_json: Option<String>,
    pub original_title: Option<String>,
    pub overview: Option<String>,
    /// Sorted by source; `Some([])` is an explicitly unrated movie.
    pub ratings: Option<Vec<MovieRating>>,
    /// At most one title per language, sorted by language.
    pub translations: Option<Vec<TitleTranslation>>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ts_rs::TS)]
pub struct MovieRating {
    /// Provider rating source in snake case, e.g. `tmdb`, `imdb`, `rotten_tomatoes`.
    pub source: String,
    pub value: f64,
    pub votes: i64,
    /// Provider rating scale, e.g. `user` or `critic`, when supplied.
    pub rating_type: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ts_rs::TS)]
pub struct TitleTranslation {
    /// Lower-case ISO 639 code with an optional region, e.g. `is` or `pt-br`.
    pub language: String,
    pub title: String,
}

#[derive(Deserialize)]
pub(super) struct WireTranslation {
    #[serde(default, deserialize_with = "super::lenient")]
    overview: Option<String>,
    title: Option<String>,
    language: Option<String>,
}

/// `rottenTomatoes` and `rotten_tomatoes` both become `rotten_tomatoes`; anything else is skipped.
fn rating_source(key: &str) -> Option<String> {
    let mut out = String::with_capacity(key.len() + 4);
    for c in key.trim().chars() {
        if c.is_ascii_uppercase() {
            if !out.is_empty() {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        } else if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' {
            out.push(c);
        } else {
            return None;
        }
    }
    (!out.is_empty() && out.len() <= MAX_RATING_SOURCE).then_some(out)
}
fn rating_type(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|v| {
            !v.is_empty()
                && v.len() <= MAX_RATING_TYPE
                && v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
        .map(str::to_ascii_lowercase)
}
fn rating_valid(r: &MovieRating) -> bool {
    rating_source(&r.source).as_deref() == Some(r.source.as_str())
        && r.value.is_finite()
        && (0.0..=MAX_RATING_VALUE).contains(&r.value)
        && (0..=MAX_VOTES).contains(&r.votes)
        && r.rating_type
            .as_deref()
            .is_none_or(|t| rating_type(Some(t)).as_deref() == Some(t))
}

/// Combines the keyed `movieRatings` object with the legacy `ratings` list the way Radarr does:
/// the first legacy entry stands in for a missing TMDb rating. Absent on both sides is `None`.
pub(super) fn ratings(
    keyed: Option<&BTreeMap<String, Option<CollectionRating>>>,
    legacy: Option<&[CollectionRating]>,
) -> Option<Vec<MovieRating>> {
    if keyed.is_none() && legacy.is_none() {
        return None;
    }
    let mut by_source = BTreeMap::new();
    for (key, value) in keyed.into_iter().flatten() {
        let (Some(source), Some(r)) = (rating_source(key), value) else {
            continue;
        };
        by_source.entry(source.clone()).or_insert(MovieRating {
            source,
            value: r.value,
            votes: r.count,
            rating_type: rating_type(r.r#type.as_deref()),
        });
    }
    if let Some(first) = legacy.and_then(<[_]>::first) {
        by_source
            .entry("tmdb".to_owned())
            .or_insert_with(|| MovieRating {
                source: "tmdb".into(),
                value: first.value,
                votes: first.count,
                rating_type: rating_type(first.r#type.as_deref()),
            });
    }
    Some(
        by_source
            .into_values()
            .filter(rating_valid)
            .take(MAX_RATINGS)
            .collect(),
    )
}

pub(crate) fn language(value: &str) -> Option<String> {
    let lower = value.trim().to_ascii_lowercase();
    let (code, region) = match lower.split_once('-') {
        Some((code, region)) => (code, Some(region)),
        None => (lower.as_str(), None),
    };
    let code_ok = (2..=3).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_lowercase());
    let region_ok =
        region.is_none_or(|r| r.len() == 2 && r.bytes().all(|b| b.is_ascii_lowercase()));
    (code_ok && region_ok).then_some(lower)
}

// Keep a deterministic, bounded set of translated plots for local metadata writers.
pub(super) fn localized_plots(wire: Option<&[WireTranslation]>) -> Option<String> {
    let wire = wire.filter(|w| w.len() <= MAX_WIRE_TRANSLATIONS)?;
    if !wire.is_empty() && wire.iter().all(|t| t.overview.is_none()) {
        return None;
    }
    let mut plots = BTreeMap::new();
    for item in wire {
        if let Some(code) = item.language.as_deref().and_then(language)
            && let Some(plot) = blank_is_none(item.overview.clone(), MAX_OVERVIEW_BYTES, true)
                .ok()
                .flatten()
        {
            plots.entry(code).or_insert(plot);
        }
    }
    writer_facts(plots)
}

pub(super) fn writer_facts(mut facts: BTreeMap<String, String>) -> Option<String> {
    const MAX_BYTES: usize = 256 * 1024;
    loop {
        let json = serde_json::to_string(&facts).ok()?;
        if json.len() <= MAX_BYTES {
            return Some(json);
        }
        facts.pop_last()?;
    }
}

/// Keeps the first usable title per language; entries without a title or a recognisable language
/// code are skipped, while a title with control characters invalidates the whole group.
pub(super) fn translations(
    wire: Option<Vec<WireTranslation>>,
) -> Result<Option<Vec<TitleTranslation>>> {
    let Some(wire) = wire else { return Ok(None) };
    if wire.len() > MAX_WIRE_TRANSLATIONS {
        return Err(MetadataError::InvalidResponse);
    }
    let mut by_language = BTreeMap::new();
    for item in wire {
        let (Some(title), Some(code)) = (item.title, item.language.as_deref().and_then(language))
        else {
            continue;
        };
        if title.trim().is_empty() {
            continue;
        }
        text(&title, MAX_TRANSLATED_TITLE_BYTES, false)?;
        if by_language.len() < MAX_TRANSLATIONS || by_language.contains_key(&code) {
            by_language.entry(code).or_insert(title);
        }
    }
    Ok(Some(
        by_language
            .into_iter()
            .map(|(language, title)| TitleTranslation { language, title })
            .collect(),
    ))
}

/// Blank text is unknown, not an explicit value.
pub(super) fn blank_is_none(
    value: Option<String>,
    max: usize,
    multiline: bool,
) -> Result<Option<String>> {
    match value {
        Some(v) if v.trim().is_empty() => Ok(None),
        Some(v) => {
            text(&v, max, multiline)?;
            Ok(Some(v))
        }
        None => Ok(None),
    }
}

impl MovieDescription {
    pub(crate) fn validated(mut self) -> Result<Self> {
        self.original_title = blank_is_none(self.original_title, MAX_ORIGINAL_TITLE_BYTES, false)?;
        self.overview = blank_is_none(self.overview, MAX_OVERVIEW_BYTES, true)?;
        if let Some(ratings) = &mut self.ratings {
            let mut seen = BTreeSet::new();
            if ratings.len() > MAX_RATINGS
                || !ratings
                    .iter()
                    .all(|r| rating_valid(r) && seen.insert(r.source.clone()))
            {
                return Err(MetadataError::InvalidResponse);
            }
            ratings.sort_by(|a, b| a.source.cmp(&b.source));
        }
        if let Some(translations) = &mut self.translations {
            let mut seen = BTreeSet::new();
            if translations.len() > MAX_TRANSLATIONS {
                return Err(MetadataError::InvalidResponse);
            }
            for t in translations.iter() {
                if language(&t.language).as_deref() != Some(t.language.as_str())
                    || !seen.insert(t.language.clone())
                {
                    return Err(MetadataError::InvalidResponse);
                }
                text(&t.title, MAX_TRANSLATED_TITLE_BYTES, false)?;
            }
            translations.sort_by(|a, b| a.language.cmp(&b.language));
        }
        Ok(self)
    }
    /// Title in `language`, when the source translated it to something other than `title`.
    pub fn translated_title(&self, language: &str, title: &str) -> Option<String> {
        translated_title(self.translations.as_deref()?, language, title)
    }
}

fn primary(language: &str) -> &str {
    match language.split_once('-').map_or(language, |(code, _)| code) {
        "nb" => "no",
        code => code,
    }
}
pub(crate) fn translated_plot(json: &str, language: &str) -> serde_json::Result<Option<String>> {
    let mut plots: BTreeMap<String, String> = serde_json::from_str(json)?;
    Ok(plots.remove(language).or_else(|| {
        plots
            .into_iter()
            .find(|(code, _)| primary(code) == primary(language))
            .map(|(_, plot)| plot)
    }))
}

/// The proxy qualifies languages with a region (`ar-SA`, `pt-BR`). An exact match wins, then the
/// first translation (sorted by language) with the same primary subtag; `None` when there is no
/// translation or it equals `title`, so callers fall back to the title.
pub fn translated_title(
    translations: &[TitleTranslation],
    language: &str,
    title: &str,
) -> Option<String> {
    let language = language.to_ascii_lowercase();
    translations
        .iter()
        .find(|t| t.language == language)
        .or_else(|| {
            translations
                .iter()
                .find(|t| primary(&t.language) == primary(&language))
        })
        .map(|t| t.title.clone())
        .filter(|t| t != title)
}

/// The proxy does not translate a movie into its own original language; that title is the
/// original title. When translations are supplied and none shares the original language's
/// primary subtag, the original title is added for that language.
pub(super) fn with_original(
    translations: Option<Vec<TitleTranslation>>,
    original_language: Option<&str>,
    original_title: Option<&str>,
) -> Option<Vec<TitleTranslation>> {
    let mut translations = translations?;
    let (Some(code), Some(title)) = (original_language.and_then(language), original_title) else {
        return Some(translations);
    };
    let covered = translations
        .iter()
        .any(|t| primary(&t.language) == primary(&code));
    if !covered
        && translations.len() < MAX_TRANSLATIONS
        && !title.trim().is_empty()
        && text(title, MAX_TRANSLATED_TITLE_BYTES, false).is_ok()
    {
        translations.push(TitleTranslation {
            language: code,
            title: title.to_owned(),
        });
        translations.sort_by(|a, b| a.language.cmp(&b.language));
    }
    Some(translations)
}

/// Private storage shape of one rating; `type` keeps the provider's wire name.
#[derive(Serialize, Deserialize)]
struct StoredRating {
    source: String,
    value: f64,
    votes: i64,
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    rating_type: Option<String>,
}
#[derive(Serialize, Deserialize)]
struct StoredTranslation {
    language: String,
    title: String,
}
/// Storage bound shared with the `translations_json` CHECK constraint (bytes).
pub const MAX_TRANSLATIONS_JSON: usize = 65_536;

/// Compact JSON for the `ratings_json` columns; validated ratings always fit their 8 KiB bound.
pub fn ratings_json(ratings: &[MovieRating]) -> Option<String> {
    serde_json::to_string(
        &ratings
            .iter()
            .map(|r| StoredRating {
                source: r.source.clone(),
                value: r.value,
                votes: r.votes,
                rating_type: r.rating_type.clone(),
            })
            .collect::<Vec<_>>(),
    )
    .ok()
}
/// Compact JSON for the `translations_json` columns. Languages are sorted, so when escaping
/// pushes a large set past the storage bound the same trailing languages are always dropped.
pub fn translations_json(translations: &[TitleTranslation]) -> Option<String> {
    let mut stored = translations
        .iter()
        .map(|t| StoredTranslation {
            language: t.language.clone(),
            title: t.title.clone(),
        })
        .collect::<Vec<_>>();
    loop {
        let encoded = serde_json::to_string(&stored).ok()?;
        if encoded.len() <= MAX_TRANSLATIONS_JSON {
            return Some(encoded);
        }
        stored.pop();
    }
}
/// Reads stored ratings; storage triggers fence the shape, so malformed text is reported as
/// `None` rather than guessed at.
pub fn parse_ratings(json: &str) -> Option<Vec<MovieRating>> {
    serde_json::from_str::<Vec<StoredRating>>(json)
        .ok()
        .map(|v| {
            v.into_iter()
                .map(|r| MovieRating {
                    source: r.source,
                    value: r.value,
                    votes: r.votes,
                    rating_type: r.rating_type,
                })
                .collect()
        })
}
pub fn parse_translations(json: &str) -> Option<Vec<TitleTranslation>> {
    serde_json::from_str::<Vec<StoredTranslation>>(json)
        .ok()
        .map(|v| {
            v.into_iter()
                .map(|t| TitleTranslation {
                    language: t.language,
                    title: t.title,
                })
                .collect()
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rating(count: i64, value: f64, kind: Option<&str>) -> CollectionRating {
        serde_json::from_value(json!({"count":count,"value":value,"type":kind})).unwrap()
    }
    #[test]
    fn keyed_ratings_normalise_sources_and_legacy_fills_tmdb_only() {
        let mut keyed = BTreeMap::new();
        keyed.insert(
            "rottenTomatoes".to_owned(),
            Some(rating(0, 91.0, Some("critic"))),
        );
        keyed.insert("imdb".to_owned(), Some(rating(2000, 7.9, Some("user"))));
        keyed.insert("metacritic".to_owned(), None);
        keyed.insert("bad key!".to_owned(), Some(rating(1, 1.0, None)));
        let legacy = [rating(55, 6.5, None)];
        let out = ratings(Some(&keyed), Some(&legacy)).unwrap();
        let sources = out.iter().map(|r| r.source.as_str()).collect::<Vec<_>>();
        assert_eq!(sources, ["imdb", "rotten_tomatoes", "tmdb"]);
        assert_eq!((out[2].value, out[2].votes), (6.5, 55));
        assert_eq!(out[1].rating_type.as_deref(), Some("critic"));
        keyed.insert("tmdb".to_owned(), Some(rating(9, 8.0, None)));
        let out = ratings(Some(&keyed), Some(&legacy)).unwrap();
        assert_eq!(out.iter().find(|r| r.source == "tmdb").unwrap().votes, 9);
        assert!(ratings(None, None).is_none());
        assert_eq!(ratings(None, Some(&[])), Some(vec![]));
    }
    #[test]
    fn translations_keep_one_title_per_known_language() {
        let wire: Vec<WireTranslation> = serde_json::from_value(json!([
            {"title":"Hringadróttinssaga","language":"IS","overview":"ignored"},
            {"title":"Second","language":"is"},
            {"title":"  ","language":"de"},
            {"title":"Pt","language":"pt-BR"},
            {"title":"No language"},
            {"title":"Bad","language":"english"}
        ]))
        .unwrap();
        let out = translations(Some(wire)).unwrap().unwrap();
        assert_eq!(
            out,
            [
                TitleTranslation {
                    language: "is".into(),
                    title: "Hringadróttinssaga".into()
                },
                TitleTranslation {
                    language: "pt-br".into(),
                    title: "Pt".into()
                },
            ]
        );
        let control: Vec<WireTranslation> =
            serde_json::from_value(json!([{"title":"a\u{1}","language":"is"}])).unwrap();
        assert!(translations(Some(control)).is_err());
        assert!(translations(None).unwrap().is_none());
        let d = MovieDescription {
            translations: Some(out),
            ..Default::default()
        };
        assert_eq!(
            d.translated_title("is", "Lord").as_deref(),
            Some("Hringadróttinssaga")
        );
        assert_eq!(d.translated_title("is", "Hringadróttinssaga"), None);
        assert_eq!(d.translated_title("en", "Lord"), None);
    }
    #[test]
    fn movie_lookup_parses_facts_and_drops_only_a_malformed_group() {
        let wire = |extra: serde_json::Value| {
            let mut v = json!({"tmdbId":8,"title":"Arc","originalTitle":"Arco","overview":"Line\nTwo",
                "movieRatings":{"tmdb":{"count":4,"value":7.0}},"translations":[{"title":"Boginn","language":"is"}]});
            v.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            serde_json::from_value::<super::super::Movie>(v)
                .unwrap()
                .details()
                .unwrap()
        };
        for patch in [
            json!({"countries":["Iceland"]}),
            json!({"tagline":null}),
            json!({"top250":12}),
            json!({"countries":[]}),
        ] {
            let serialized = wire(patch.clone()).description.kodi_json.unwrap();
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&serialized).unwrap(),
                patch
            );
        }
        let full = wire(json!({})).description;
        assert_eq!(full.original_title.as_deref(), Some("Arco"));
        assert_eq!(full.overview.as_deref(), Some("Line\nTwo"));
        assert_eq!(full.ratings.as_ref().unwrap()[0].votes, 4);
        assert_eq!(full.translations.as_ref().unwrap()[0].title, "Boginn");
        let broken = wire(
            json!({"overview":"bad\u{1}","translations":[{"title":"x\u{2}","language":"is"}],
            "movieRatings":{"tmdb":{"count":-1,"value":7.0}}}),
        )
        .description;
        assert!(
            broken.overview.is_none() && broken.ratings.is_none() && broken.translations.is_none()
        );
        assert_eq!(broken.original_title.as_deref(), Some("Arco"));
        let absent: super::super::MovieDetails =
            serde_json::from_value(json!({"tmdb_id":8,"title":"Arc"})).unwrap();
        assert!(absent.description.ratings.is_none() && absent.description.translations.is_none());
    }
    /// Captured movie-service documents go through the same key normalization as the fetch path.
    fn fixture(text: &str) -> serde_json::Value {
        super::super::camel_keys(serde_json::from_str(text).unwrap())
    }
    #[test]
    fn live_movie_shape_yields_ratings_translations_and_regional_certification() {
        let wire = fixture(include_str!(
            "../../tests/fixtures/metadata-live/radarr-movie-603.json"
        ));
        let movie = serde_json::from_value::<super::super::Movie>(wire)
            .unwrap()
            .details_for("au")
            .unwrap();
        assert_eq!(movie.certification.as_deref(), Some("M"));
        let d = movie.description;
        assert_eq!(d.original_title.as_deref(), Some("The Matrix"));
        assert!(d.overview.is_some());
        let ratings = d.ratings.unwrap();
        assert_eq!(
            ratings
                .iter()
                .map(|r| r.source.as_str())
                .collect::<Vec<_>>(),
            ["imdb", "metacritic", "rotten_tomatoes", "tmdb", "trakt"]
        );
        let tmdb = ratings.iter().find(|r| r.source == "tmdb").unwrap();
        assert_eq!((tmdb.value, tmdb.votes), (8.268, 29563));
        assert_eq!(tmdb.rating_type.as_deref(), Some("user"));
        let tomatoes = ratings
            .iter()
            .find(|r| r.source == "rotten_tomatoes")
            .unwrap();
        assert_eq!(tomatoes.value, 83.0);
        let translations = d.translations.unwrap();
        // Region-qualified codes are kept; the original language gets the original title.
        assert_eq!(
            translations
                .iter()
                .map(|t| t.language.as_str())
                .collect::<Vec<_>>(),
            ["ar-sa", "az-az", "be-by", "en"]
        );
        assert_eq!(
            translated_title(&translations, "ar", "The Matrix").as_deref(),
            Some("الماتريكس")
        );
        assert_eq!(translated_title(&translations, "en", "The Matrix"), None);
        assert_eq!(translated_title(&translations, "is", "The Matrix"), None);
    }
    #[test]
    fn live_collection_shape_yields_collection_and_member_translations() {
        let wire = fixture(include_str!(
            "../../tests/fixtures/metadata-live/radarr-collection-2344.json"
        ));
        let graph =
            serde_json::from_value::<super::super::collections::WireCollectionForTest>(wire)
                .unwrap()
                .normalize_for(2344, "be")
                .unwrap();
        let own = graph.translations.as_deref().unwrap();
        assert_eq!(
            translated_title(own, "bg", &graph.title).as_deref(),
            Some("Матрицата (поредица)")
        );
        let reloaded = graph
            .movies
            .iter()
            .find(|m| m.movie.tmdb_id == 604)
            .unwrap();
        assert_eq!(reloaded.movie.certification.as_deref(), Some("18"));
        let facts = &reloaded.movie.description;
        assert_eq!(facts.original_title.as_deref(), Some("The Matrix Reloaded"));
        assert_eq!(facts.ratings.as_ref().unwrap().len(), 5);
        let translations = facts.translations.as_deref().unwrap();
        assert_eq!(
            translated_title(translations, "de", &reloaded.movie.title).as_deref(),
            Some("Matrix Reloaded")
        );
        // en-US already covers the original language, so no bare `en` entry is added.
        assert!(translations.iter().all(|t| t.language != "en"));
        assert_eq!(
            translated_title(translations, "en", &reloaded.movie.title),
            None
        );
    }
    #[test]
    fn validation_rejects_out_of_bounds_and_duplicate_groups() {
        let ok = MovieDescription {
            original_title: Some(" ".into()),
            overview: Some("Line\nTwo".into()),
            ratings: Some(vec![MovieRating {
                source: "tmdb".into(),
                value: 7.0,
                votes: 3,
                rating_type: None,
            }]),
            translations: Some(vec![]),
            ..Default::default()
        }
        .validated()
        .unwrap();
        assert!(ok.original_title.is_none());
        for bad in [
            MovieDescription {
                ratings: Some(vec![MovieRating {
                    source: "tmdb".into(),
                    value: f64::NAN,
                    votes: 0,
                    rating_type: None,
                }]),
                ..Default::default()
            },
            MovieDescription {
                ratings: Some(vec![MovieRating {
                    source: "Tmdb".into(),
                    value: 1.0,
                    votes: 0,
                    rating_type: None,
                }]),
                ..Default::default()
            },
            MovieDescription {
                ratings: Some(vec![MovieRating {
                    source: "tmdb".into(),
                    value: 1.0,
                    votes: -1,
                    rating_type: None,
                }]),
                ..Default::default()
            },
            MovieDescription {
                translations: Some(vec![
                    TitleTranslation {
                        language: "is".into(),
                        title: "a".into(),
                    },
                    TitleTranslation {
                        language: "is".into(),
                        title: "b".into(),
                    },
                ]),
                ..Default::default()
            },
            MovieDescription {
                original_title: Some("x".repeat(1025)),
                ..Default::default()
            },
        ] {
            assert!(bad.validated().is_err());
        }
    }

    #[test]
    fn norwegian_bokmal_reconciles_with_no_for_titles_and_plots() {
        let translations = vec![TitleTranslation {
            language: "no-no".into(),
            title: "Norsk tittel".into(),
        }];
        assert_eq!(
            translated_title(&translations, "nb", "English Title").as_deref(),
            Some("Norsk tittel")
        );
        assert_eq!(
            translated_plot(r#"{"no-no":"Norsk handling"}"#, "nb")
                .unwrap()
                .as_deref(),
            Some("Norsk handling")
        );
        // Exact match still takes precedence when both codes are present.
        assert_eq!(
            translated_plot(r#"{"nb":"Bokmål handling","no-no":"Norsk handling"}"#, "nb")
                .unwrap()
                .as_deref(),
            Some("Bokmål handling")
        );
    }
}

/// Optional provider facts, independent of title identity and language selection.
#[derive(Default, Deserialize)]
pub(super) struct MovieExtras {
    #[serde(default, deserialize_with = "super::lenient")]
    tagline: Option<Option<String>>,
    #[serde(
        default,
        alias = "productionCountries",
        alias = "production_countries",
        deserialize_with = "super::lenient"
    )]
    countries: Option<Option<Vec<serde_json::Value>>>,
    #[serde(
        default,
        alias = "top250",
        alias = "imdbTop250",
        deserialize_with = "super::lenient"
    )]
    top_250: Option<Option<i64>>,
}
impl MovieExtras {
    pub(super) fn json(self) -> Option<String> {
        // lenient deserializes a present null to Some(None). Only supplied
        // fields enter the JSON merge patch, where null removes a stored value.
        let mut patch = serde_json::Map::new();
        if let Some(value) = self.tagline
            && let Ok(tagline) = blank_is_none(value, 1024, false)
        {
            patch.insert("tagline".into(), serde_json::json!(tagline));
        }
        if let Some(top) = self.top_250
            && top.is_none_or(|rank| (1..=250).contains(&rank))
        {
            patch.insert("top250".into(), serde_json::json!(top));
        }
        if let Some(countries) = self.countries {
            let names = countries.map(|rows| {
                rows.into_iter()
                    .take(32)
                    .filter_map(|value| {
                        let name = value.as_str().or_else(|| value["name"].as_str())?;
                        blank_is_none(Some(name.to_owned()), 128, false)
                            .ok()
                            .flatten()
                    })
                    .collect::<Vec<_>>()
            });
            patch.insert("countries".into(), serde_json::json!(names));
        }
        (!patch.is_empty()).then(|| serde_json::Value::Object(patch).to_string())
    }
}
