//! Clean-room naming-template renderer and parser.
//!
//! Pure functions only: no database access, no filesystem access, no clock. Callers
//! supply trusted facts (sourced from the DB) and get back either a validated
//! [`Template`] (parse time, no facts needed) or a sanitized rendered path (render
//! time, facts required). The token vocabulary, grammar and sanitization rules here
//! are an independent design; they intentionally do not reproduce any upstream
//! filename-builder algorithm.
use super::media::{LanguageFilter, MediaNamingFacts, MediaToken};
use crate::api::MediaDomain;
use std::fmt;

/// Templates longer than this are rejected before parsing begins.
pub const MAX_TEMPLATE_BYTES: usize = 1024;
/// Each rendered path component (a single filename, or one folder segment) is
/// capped at this many bytes. The cap applies to the rendered value itself; a
/// caller that appends a file extension afterwards must budget for it separately.
pub const MAX_COMPONENT_BYTES: usize = 255;
const MAX_PAD_DIGITS: usize = 4;
/// The shortest text `:N` may leave, ellipsis included.
pub(super) const MIN_SHORTENED_BYTES: usize = 5;

/// Which naming_settings column a template came from. Determines whether a
/// literal `/` is a hard error (a single-file name) or a folder separator
/// (a multi-segment folder path), and which tokens are admitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TemplateField {
    StandardEpisode,
    DailyEpisode,
    AnimeEpisode,
    SeriesFolder,
    SeasonFolder,
    SpecialsFolder,
    StandardMovie,
    MovieFolder,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FieldKind {
    Filename,
    Folder,
}
impl TemplateField {
    fn kind(self) -> FieldKind {
        use TemplateField::*;
        match self {
            StandardEpisode | DailyEpisode | AnimeEpisode | StandardMovie => FieldKind::Filename,
            SeriesFolder | SeasonFolder | SpecialsFolder | MovieFolder => FieldKind::Folder,
        }
    }
    fn domain(self) -> MediaDomain {
        use TemplateField::*;
        match self {
            StandardEpisode | DailyEpisode | AnimeEpisode | SeriesFolder | SeasonFolder
            | SpecialsFolder => MediaDomain::Tv,
            StandardMovie | MovieFolder => MediaDomain::Movies,
        }
    }
    fn allows(self, token: &Token) -> bool {
        use TemplateField::*;
        if matches!(token, Token::Absolute(_)) {
            return self == AnimeEpisode;
        }
        let file = matches!(
            token,
            Token::QualityTitle
                | Token::QualityFull
                | Token::QualityProper
                | Token::QualityReal
                | Token::ReleaseGroup(_)
                | Token::ReleaseHash
                | Token::OriginalTitle
                | Token::OriginalFilename
                | Token::Media(_)
                | Token::CustomFormats { .. }
        );
        let series = matches!(
            token,
            Token::SeriesTitle(_)
                | Token::SeriesInitial
                | Token::SeriesYear
                | Token::TvdbId
                | Token::TmdbId
                | Token::TvMazeId
                | Token::ImdbId
        );
        let movie = matches!(
            token,
            Token::MovieTitle(..)
                | Token::MovieOriginal(_)
                | Token::MovieCollection(_)
                | Token::MovieCertification
                | Token::MovieInitial
                | Token::ReleaseYear
                | Token::EditionTags
                | Token::TmdbId
                | Token::ImdbId
        );
        match self {
            StandardEpisode | DailyEpisode | AnimeEpisode => {
                file || series
                    || matches!(
                        token,
                        Token::Season(_)
                            | Token::Episode(_)
                            | Token::SeasonTitle { .. }
                            | Token::EpisodeTitle { .. }
                            | Token::AirDate
                    )
            }
            SeriesFolder => series,
            SeasonFolder | SpecialsFolder => {
                series || matches!(token, Token::Season(_) | Token::SeasonTitle { .. })
            }
            StandardMovie => file || movie,
            MovieFolder => movie,
        }
    }
    /// Every token the field accepts, for messages and the settings form.
    pub fn supported_tokens(self) -> impl Iterator<Item = &'static str> {
        NAMES
            .iter()
            .filter(move |(_, token)| {
                token.domain().is_none_or(|d| d == self.domain()) && self.allows(token)
            })
            .map(|(name, _)| *name)
    }
    /// The name the settings form shows, for messages people read.
    pub fn label(self) -> &'static str {
        use TemplateField::*;
        match self {
            StandardEpisode => "Standard episode format",
            DailyEpisode => "Daily episode format",
            AnimeEpisode => "Anime episode format",
            SeriesFolder => "Series folder format",
            SeasonFolder => "Season folder format",
            SpecialsFolder => "Specials folder format",
            StandardMovie => "Standard movie format",
            MovieFolder => "Movie folder format",
        }
    }
    /// The `naming_settings` column name.
    pub fn name(self) -> &'static str {
        use TemplateField::*;
        match self {
            StandardEpisode => "standard_episode_format",
            DailyEpisode => "daily_episode_format",
            AnimeEpisode => "anime_episode_format",
            SeriesFolder => "series_folder_format",
            SeasonFolder => "season_folder_format",
            SpecialsFolder => "specials_folder_format",
            StandardMovie => "standard_movie_format",
            MovieFolder => "movie_folder_format",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum TitleYear {
    #[default]
    AsStored,
    With,
    Without,
}
/// How a series or movie title is written.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct TitleForm {
    /// Without punctuation.
    clean: bool,
    /// `Title, The`.
    article_last: bool,
    year: TitleYear,
}
impl TitleForm {
    const PLAIN: Self = Self {
        clean: false,
        article_last: false,
        year: TitleYear::AsStored,
    };
    /// Reads what follows `Series` or `Movie`: `Title`, `CleanTitle`, `TitleTheYear`, ...
    fn read(text: &str) -> Option<Self> {
        let (clean, rest) = match text.strip_prefix("clean") {
            Some(rest) => (true, rest),
            None => (false, text),
        };
        let rest = rest.strip_prefix("title")?;
        let (article_last, rest) = match rest.strip_prefix("the") {
            Some(rest) => (true, rest),
            None => (false, rest),
        };
        let year = match rest {
            "" => TitleYear::AsStored,
            "year" => TitleYear::With,
            "withoutyear" => TitleYear::Without,
            _ => return None,
        };
        Some(Self {
            clean,
            article_last,
            year,
        })
    }
    fn write(self, title: &str, year: Option<i64>) -> String {
        let (name, stored_year) = split_year(title);
        let mut out = if self.article_last {
            article_last(name)
        } else {
            name.to_owned()
        };
        let year = match self.year {
            TitleYear::AsStored => stored_year.map(str::to_owned),
            TitleYear::Without => None,
            TitleYear::With => stored_year
                .map(str::to_owned)
                .or_else(|| year.map(|y| y.to_string())),
        };
        if self.clean {
            out = clean_title(&out);
        }
        if let Some(year) = year {
            out.push_str(&if self.clean {
                format!(" {year}")
            } else {
                format!(" ({year})")
            });
        }
        out
    }
}
/// `Title (2020)` as the title and its year.
fn split_year(title: &str) -> (&str, Option<&str>) {
    title
        .strip_suffix(')')
        .and_then(|t| t.rsplit_once(" ("))
        .filter(|(name, year)| {
            !name.trim().is_empty() && year.len() == 4 && year.bytes().all(|b| b.is_ascii_digit())
        })
        .map_or((title, None), |(name, year)| (name, Some(year)))
}
/// `The Office (US)` as `Office, The (US)`.
fn article_last(title: &str) -> String {
    let Some((article, rest)) = title
        .split_once(' ')
        .filter(|(a, _)| ["the", "a", "an"].contains(&a.to_ascii_lowercase().as_str()))
    else {
        return title.to_owned();
    };
    let (name, note) = match rest.rfind(" (") {
        Some(at) if at > 0 && rest.ends_with(')') => rest.split_at(at),
        _ => (rest, ""),
    };
    format!("{name}, {article}{note}")
}
/// Drops punctuation that players and scripts trip over, and spells out `&`.
fn clean_title(title: &str) -> String {
    let mut out = String::with_capacity(title.len());
    for c in title.chars() {
        match c {
            '&' => out.push_str(" and "),
            '/' | '\\' | '.' | '_' | '|' => out.push(' '),
            '\'' | '"' | '`' | '\u{2018}' | '\u{2019}' | '\u{201c}' | '\u{201d}' | ',' | ':'
            | ';' | '?' | '*' | '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>' => {}
            _ => out.push(c),
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}
/// The `[1A2B3C4D]` checksum that anime releases carry.
fn release_hash(title: &str) -> Option<&str> {
    title
        .split(['[', ']', '(', ')'])
        .skip(1)
        .find(|s| s.len() == 8 && s.bytes().all(|b| b.is_ascii_hexdigit()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    SeriesTitle(TitleForm),
    /// The letter a library sorts a title under.
    SeriesInitial,
    SeriesYear,
    TvdbId,
    TvMazeId,
    ImdbId,
    TmdbId,
    Season(u8),
    Episode(u8),
    Absolute(u8),
    SeasonTitle {
        clean: bool,
    },
    EpisodeTitle {
        clean: bool,
    },
    AirDate,
    QualityTitle,
    QualityFull,
    QualityProper,
    QualityReal,
    ReleaseGroup(String),
    ReleaseHash,
    OriginalTitle,
    OriginalFilename,
    MovieTitle(TitleForm, Option<String>),
    MovieOriginal(TitleForm),
    MovieCollection(TitleForm),
    MovieCertification,
    MovieInitial,
    ReleaseYear,
    EditionTags,
    Media(MediaToken),
    CustomFormats {
        singular: bool,
        filter: String,
    },
}
/// Tokens as people write them. Title variants and custom formats are read by rule.
const NAMES: &[(&str, Token)] = &[
    ("Series Title", Token::SeriesTitle(TitleForm::PLAIN)),
    ("Series TitleFirstCharacter", Token::SeriesInitial),
    ("Series Year", Token::SeriesYear),
    ("Movie Title", Token::MovieTitle(TitleForm::PLAIN, None)),
    (
        "Movie OriginalTitle",
        Token::MovieOriginal(TitleForm::PLAIN),
    ),
    (
        "Movie CleanOriginalTitle",
        Token::MovieOriginal(TitleForm {
            clean: true,
            ..TitleForm::PLAIN
        }),
    ),
    ("Movie Collection", Token::MovieCollection(TitleForm::PLAIN)),
    (
        "Movie CleanCollection",
        Token::MovieCollection(TitleForm {
            clean: true,
            ..TitleForm::PLAIN
        }),
    ),
    (
        "Movie CollectionThe",
        Token::MovieCollection(TitleForm {
            article_last: true,
            ..TitleForm::PLAIN
        }),
    ),
    (
        "Movie CleanCollectionThe",
        Token::MovieCollection(TitleForm {
            clean: true,
            article_last: true,
            ..TitleForm::PLAIN
        }),
    ),
    ("Movie Certification", Token::MovieCertification),
    ("Movie TitleFirstCharacter", Token::MovieInitial),
    ("Release Year", Token::ReleaseYear),
    ("Edition Tags", Token::EditionTags),
    ("TvdbId", Token::TvdbId),
    ("TvMazeId", Token::TvMazeId),
    ("TmdbId", Token::TmdbId),
    ("ImdbId", Token::ImdbId),
    ("season:00", Token::Season(2)),
    ("episode:00", Token::Episode(2)),
    ("absolute:000", Token::Absolute(3)),
    ("Air-Date", Token::AirDate),
    ("Season Title", Token::SeasonTitle { clean: false }),
    ("Season CleanTitle", Token::SeasonTitle { clean: true }),
    ("Episode Title", Token::EpisodeTitle { clean: false }),
    ("Episode CleanTitle", Token::EpisodeTitle { clean: true }),
    ("Quality Full", Token::QualityFull),
    ("Quality Title", Token::QualityTitle),
    ("Quality Proper", Token::QualityProper),
    ("Quality Real", Token::QualityReal),
    ("Release Group", Token::ReleaseGroup(String::new())),
    ("Release Hash", Token::ReleaseHash),
    ("Original Title", Token::OriginalTitle),
    ("Original Filename", Token::OriginalFilename),
    ("MediaInfo Simple", Token::Media(MediaToken::Simple)),
    (
        "MediaInfo Full",
        Token::Media(MediaToken::Full(LanguageFilter::ANY)),
    ),
    ("MediaInfo VideoCodec", Token::Media(MediaToken::VideoCodec)),
    ("MediaInfo Video", Token::Media(MediaToken::VideoCodec)),
    (
        "MediaInfo VideoBitDepth",
        Token::Media(MediaToken::VideoBitDepth),
    ),
    (
        "MediaInfo VideoDynamicRange",
        Token::Media(MediaToken::VideoDynamicRange),
    ),
    (
        "MediaInfo VideoDynamicRangeType",
        Token::Media(MediaToken::VideoDynamicRangeType),
    ),
    ("MediaInfo AudioCodec", Token::Media(MediaToken::AudioCodec)),
    ("MediaInfo Audio", Token::Media(MediaToken::AudioCodec)),
    (
        "MediaInfo AudioChannels",
        Token::Media(MediaToken::AudioChannels),
    ),
    (
        "MediaInfo AudioLanguages",
        Token::Media(MediaToken::AudioLanguages(LanguageFilter::ANY)),
    ),
    (
        "MediaInfo AudioLanguagesAll",
        Token::Media(MediaToken::AudioLanguagesAll(LanguageFilter::ANY)),
    ),
    (
        "MediaInfo SubtitleLanguages",
        Token::Media(MediaToken::SubtitleLanguages(LanguageFilter::ANY)),
    ),
    (
        "MediaInfo SubtitleLanguagesAll",
        Token::Media(MediaToken::SubtitleLanguages(LanguageFilter::ANY)),
    ),
    ("MediaInfo 3D", Token::Media(MediaToken::ThreeD)),
];
impl Token {
    /// `None` means the token is shared by both domains.
    fn domain(&self) -> Option<MediaDomain> {
        match self {
            Token::SeriesTitle(_)
            | Token::SeriesInitial
            | Token::SeriesYear
            | Token::TvdbId
            | Token::TvMazeId
            | Token::Season(_)
            | Token::Episode(_)
            | Token::Absolute(_)
            | Token::SeasonTitle { .. }
            | Token::EpisodeTitle { .. }
            | Token::AirDate => Some(MediaDomain::Tv),
            Token::MovieTitle(..)
            | Token::MovieOriginal(_)
            | Token::MovieCollection(_)
            | Token::MovieCertification
            | Token::MovieInitial
            | Token::ReleaseYear
            | Token::Media(MediaToken::ThreeD)
            | Token::EditionTags => Some(MediaDomain::Movies),
            _ => None,
        }
    }
    /// Text that `:N` may shorten.
    fn shortens(&self) -> bool {
        matches!(
            self,
            Token::SeriesTitle(_)
                | Token::MovieTitle(..)
                | Token::MovieOriginal(_)
                | Token::MovieCollection(_)
                | Token::SeasonTitle { .. }
                | Token::EpisodeTitle { .. }
                | Token::EditionTags
                | Token::ReleaseGroup(_)
                | Token::OriginalTitle
                | Token::OriginalFilename
        )
    }
    /// Whether the value can hold repeated separators on purpose.
    fn writes_marks(&self, style: &Style) -> bool {
        style.limit != 0 || matches!(self, Token::Media(_))
    }
    /// Facts that many files lack. Separators around one that is missing are not repeated.
    fn often_missing(&self) -> bool {
        matches!(
            self,
            Token::CustomFormats { .. }
                | Token::Media(_)
                | Token::QualityProper
                | Token::QualityReal
                | Token::ReleaseGroup(_)
                | Token::ReleaseHash
                | Token::OriginalTitle
                | Token::OriginalFilename
                | Token::SeriesYear
                | Token::TvdbId
                | Token::TvMazeId
                | Token::TmdbId
                | Token::ImdbId
                | Token::MovieCertification
                | Token::MovieCollection(_)
        )
    }
}
/// How a token was written: what surrounds its value, and how the value is shaped.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Style {
    /// Emitted before and after a value, and left out when there is none.
    prefix: String,
    suffix: String,
    /// Replaces the spaces of the value.
    separator: String,
    case: LetterCase,
    /// Bytes to keep: from the start, or from the end when negative.
    limit: i16,
}
impl Style {
    fn shape(&self, value: &str) -> String {
        let value = match self.case {
            LetterCase::Lower => value.to_lowercase(),
            LetterCase::Upper => value.to_uppercase(),
            LetterCase::Preserve => value.to_owned(),
        };
        let value = if self.separator.trim().is_empty() {
            value
        } else {
            value.replace(' ', &self.separator)
        };
        shorten(value, self.limit)
    }
}
const ELLIPSIS: &str = "...";
fn shorten(value: String, limit: i16) -> String {
    let max = usize::from(limit.unsigned_abs());
    if max == 0 || value.len() <= max {
        return value;
    }
    let room = max.saturating_sub(ELLIPSIS.len());
    if limit > 0 {
        let kept = cap_bytes(&value, room).trim_end_matches([' ', '.', '-', '_']);
        format!("{kept}{ELLIPSIS}")
    } else {
        let mut start = value.len() - room;
        while !value.is_char_boundary(start) {
            start += 1;
        }
        let kept = value[start..].trim_start_matches([' ', '.', '-', '_']);
        format!("{ELLIPSIS}{kept}")
    }
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum LetterCase {
    #[default]
    Preserve,
    Lower,
    Upper,
}

fn parse_pad(digits: &str) -> Option<u8> {
    if digits.is_empty() || digits.len() > MAX_PAD_DIGITS || !digits.bytes().all(|b| b == b'0') {
        return None;
    }
    Some(digits.len() as u8)
}
/// Selectors are exact names, so a trailing `)`/`]` that closes a bracket opened inside the
/// selector (`DV (WEB-DL)`) stays in it; only unbalanced trailing punctuation is the
/// conditional suffix. `end` is the boundary after trimming all suffix punctuation.
fn balanced_selector_end(filter: &str, mut end: usize) -> usize {
    let unclosed =
        |s: &str, open: char, close: char| s.matches(open).count() > s.matches(close).count();
    for ch in filter[end..].chars() {
        let head = &filter[..end];
        if !((ch == ')' && unclosed(head, '(', ')')) || (ch == ']' && unclosed(head, '[', ']'))) {
            break;
        }
        end += ch.len_utf8();
    }
    end
}
const LEADING: [char; 6] = [' ', '.', '-', '_', '[', '('];
const TRAILING: [char; 6] = [' ', '.', '-', '_', ']', ')'];
fn parse_token(text: &str) -> Result<(Token, Style), TemplateError> {
    if text.chars().any(char::is_control) {
        return Err(TemplateError::IllegalLiteralCharacter);
    }
    let named = || format!("{{{text}}}");
    let (identifier, modifier) = match text.split_once(':') {
        Some((identifier, modifier)) => (identifier, Some(modifier)),
        None => (text, None),
    };
    let start = identifier.trim_start_matches(LEADING);
    let end = start.trim_end_matches(TRAILING);
    if !end
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '.' | '-' | '_'))
    {
        return Err(TemplateError::UnknownToken(named()));
    }
    let normalized: String = end
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    let custom_formats = matches!(normalized.as_str(), "customformat" | "customformats");
    // Closing punctuation after the name, or after what follows the colon, belongs to the style.
    let suffix_text = modifier.unwrap_or(start);
    let mut suffix_start = suffix_text.trim_end_matches(TRAILING).len();
    if custom_formats && modifier.is_some() {
        suffix_start = balanced_selector_end(suffix_text, suffix_start);
    }
    let modifier = modifier.map(|m| &m[..suffix_start]);
    let letters = || end.chars().filter(|c| c.is_alphabetic());
    let mut style = Style {
        prefix: identifier[..identifier.len() - start.len()].to_owned(),
        suffix: suffix_text[suffix_start..].to_owned(),
        separator: end
            .chars()
            .skip_while(|c| c.is_ascii_alphanumeric())
            .take_while(|c| !c.is_ascii_alphanumeric())
            .collect(),
        case: if letters().all(char::is_lowercase) {
            LetterCase::Lower
        } else if letters().all(char::is_uppercase) {
            LetterCase::Upper
        } else {
            LetterCase::Preserve
        },
        limit: 0,
    };
    let number = |token: fn(u8) -> Token| {
        modifier
            .map_or(Some(1), parse_pad)
            .map(token)
            .ok_or_else(|| TemplateError::InvalidPadding(named()))
    };
    let token = match normalized.as_str() {
        "customformat" | "customformats" => Token::CustomFormats {
            singular: normalized == "customformat",
            // Selectors are exact names; only the token's own name is normalized.
            filter: modifier.unwrap_or_default().to_owned(),
        },
        "season" => number(Token::Season)?,
        "episode" => number(Token::Episode)?,
        "absolute" => number(Token::Absolute)?,
        name => {
            let form = |prefix| name.strip_prefix(prefix).and_then(TitleForm::read);
            let mut token = form("series")
                .map(Token::SeriesTitle)
                .or_else(|| form("movie").map(|form| Token::MovieTitle(form, None)))
                .or_else(|| {
                    NAMES
                        .iter()
                        .find(|(known, _)| {
                            known
                                .bytes()
                                .filter(u8::is_ascii_alphanumeric)
                                .map(|b| b.to_ascii_lowercase())
                                .eq(name.bytes())
                        })
                        .map(|(_, token)| token.clone())
                })
                .ok_or_else(|| TemplateError::UnknownToken(named()))?;
            let languages = match &mut token {
                Token::Media(media) => media.filter_mut(),
                _ => None,
            };
            if let Some(filter) = languages {
                if let Some(text) = modifier {
                    *filter = LanguageFilter::read(text)
                        .ok_or_else(|| TemplateError::InvalidLanguages(named()))?;
                }
                // `{[MediaInfo AudioLanguages]}` brings the bracket that the list has by default.
                filter.plain = style.prefix.ends_with('[') && name != "mediainfofull";
            } else if let Token::ReleaseGroup(default) = &mut token
                && let Some(group) = modifier
                && group.starts_with(|c: char| c.is_ascii_alphabetic())
                && group.len() <= 64
                && group
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
            {
                *default = group.to_owned();
            } else if let Token::MovieTitle(_, language) = &mut token
                && let Some(code) = modifier
                && code.starts_with(|c: char| c.is_ascii_alphabetic())
            {
                *language = Some(
                    crate::metadata::description::language(code)
                        .ok_or_else(|| TemplateError::UnknownToken(named()))?,
                );
            } else if let Some(limit) = modifier {
                if !token.shortens() {
                    return Err(TemplateError::UnknownToken(named()));
                }
                style.limit = limit
                    .parse::<i16>()
                    .ok()
                    .filter(|n| {
                        (MIN_SHORTENED_BYTES..=MAX_COMPONENT_BYTES)
                            .contains(&usize::from(n.unsigned_abs()))
                    })
                    .ok_or_else(|| TemplateError::InvalidLength(named()))?;
            }
            token
        }
    };
    Ok((token, style))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TemplateError {
    Empty,
    TooLong,
    UnbalancedBraces,
    /// Braces inside braces, other than literal text around one token.
    NestedBraces,
    UnknownToken(String),
    WrongDomain(String),
    NotAllowedInField(String),
    InvalidPadding(String),
    InvalidLength(String),
    InvalidLanguages(String),
    PathSeparatorInFilename,
    EmptyPathComponent,
    IllegalLiteralCharacter,
}
impl fmt::Display for TemplateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "template must not be empty; use null to unset"),
            Self::TooLong => write!(f, "template exceeds {MAX_TEMPLATE_BYTES} bytes"),
            Self::UnbalancedBraces => write!(f, "template has unbalanced {{ }} braces"),
            Self::NestedBraces => write!(
                f,
                "braces inside braces must hold one token, such as {{imdb-{{ImdbId}}}}"
            ),
            Self::UnknownToken(t) => write!(f, "unknown token {t}"),
            Self::WrongDomain(t) => write!(f, "token {t} belongs to another media domain"),
            Self::NotAllowedInField(t) => write!(f, "token {t} is not allowed in this field"),
            Self::InvalidPadding(t) => write!(f, "invalid zero-padding in {t}; use 1 to 4 zeros"),
            Self::InvalidLength(t) => write!(
                f,
                "invalid length in {t}; use {MIN_SHORTENED_BYTES} to {MAX_COMPONENT_BYTES}"
            ),
            Self::InvalidLanguages(t) => write!(
                f,
                "invalid language filter in {t}; use codes such as EN+DE, -DE or EN+"
            ),
            Self::PathSeparatorInFilename => write!(f, "filename templates must not contain '/'"),
            Self::EmptyPathComponent => write!(f, "template produces an empty path component"),
            Self::IllegalLiteralCharacter => {
                write!(f, "template literal text contains a control character")
            }
        }
    }
}

#[derive(Debug, Clone)]
enum Segment {
    Literal(String),
    Token(Token, Style),
}
/// Whether separators around a missing value are dropped along with it.
fn collapses(component: &[Segment]) -> bool {
    component.iter().any(|s| {
        matches!(s, Segment::Token(token, style)
            if token.often_missing() || !style.prefix.is_empty() || !style.suffix.is_empty())
    })
}
/// Custom formats have always shortened repeated separators in the whole name. Marks that a token
/// writes itself, as `...` for a cut or `--` for other languages, stay.
fn squeezes(component: &[Segment]) -> bool {
    component
        .iter()
        .any(|s| matches!(s, Segment::Token(Token::CustomFormats { .. }, _)))
}
fn squeezed(text: &str) -> String {
    let mut previous = None;
    text.chars()
        .filter(|&c| {
            let keep = previous != Some(c) || !matches!(c, ' ' | '.' | '-' | '_');
            previous = Some(c);
            keep
        })
        .collect()
}
/// `text` without the separator that `out` already ends with.
fn joined<'a>(out: &str, text: &'a str, collapse: bool) -> &'a str {
    match out.chars().next_back() {
        Some(last) if collapse && matches!(last, ' ' | '.' | '-' | '_') => {
            text.trim_start_matches(last)
        }
        _ => text,
    }
}

/// A parsed, validated template. Structurally sound; still needs facts to render.
#[derive(Debug, Clone)]
pub struct Template {
    domain: MediaDomain,
    components: Vec<Vec<Segment>>,
}

impl Template {
    /// What a saved format still needs so that two different items cannot get the same name.
    /// Specials share one folder, so a fixed name is fine there.
    pub(super) fn missing_identity(&self, field: TemplateField) -> Option<&'static str> {
        let has = |wanted: fn(&Token) -> bool| {
            self.components
                .iter()
                .flatten()
                .any(|s| matches!(s, Segment::Token(token, _) if wanted(token)))
        };
        let numbered =
            has(|t| matches!(t, Token::Season(_))) && has(|t| matches!(t, Token::Episode(_)));
        let (identified, needs) = match field {
            TemplateField::StandardEpisode => (numbered, "{season:00} and {episode:00}"),
            TemplateField::DailyEpisode => (
                numbered || has(|t| matches!(t, Token::AirDate)),
                "{Air-Date}, or {season:00} and {episode:00}",
            ),
            TemplateField::AnimeEpisode => (
                numbered || has(|t| matches!(t, Token::Absolute(_))),
                "{absolute:000}, or {season:00} and {episode:00}",
            ),
            TemplateField::SeriesFolder => (
                has(|t| matches!(t, Token::SeriesTitle(_))),
                "{Series Title}",
            ),
            TemplateField::SeasonFolder => (has(|t| matches!(t, Token::Season(_))), "{season:00}"),
            TemplateField::SpecialsFolder => (true, ""),
            TemplateField::StandardMovie | TemplateField::MovieFolder => (
                has(|t| matches!(t, Token::MovieTitle(..) | Token::MovieOriginal(_))),
                "{Movie Title}",
            ),
        };
        (!identified).then_some(needs)
    }
    /// The template for the folder of a new title. Fixed text follows the same character rules as a
    /// title. A year that is not known takes the brackets around it along, and a level that held
    /// nothing else is left out.
    pub(super) fn for_new_folder(mut self, year_known: bool) -> Self {
        let safe = |text: &mut String| *text = replace_illegal(text, true).unwrap_or_default();
        for segment in self.components.iter_mut().flatten() {
            match segment {
                Segment::Literal(text) => safe(text),
                Segment::Token(_, style) => {
                    safe(&mut style.prefix);
                    safe(&mut style.suffix);
                }
            }
        }
        if year_known {
            self
        } else {
            self.without_year()
        }
    }
    fn without_year(mut self) -> Self {
        self.components.iter_mut().for_each(drop_year_brackets);
        self.components.retain(|level| {
            !level.iter().all(|segment| match segment {
                Segment::Literal(text) => trim_edges(text).is_empty(),
                Segment::Token(token, _) => {
                    matches!(token, Token::ReleaseYear | Token::SeriesYear)
                }
            })
        });
        self
    }
    /// The template to use for a series without a known year, when that differs.
    fn for_undated_series(&self, item: &ItemNamingFacts) -> Option<Self> {
        let dated = self
            .components
            .iter()
            .flatten()
            .any(|s| matches!(s, Segment::Token(Token::SeriesYear, _)));
        (dated && item.year.is_none()).then(|| self.clone().without_year())
    }
    pub(super) fn uses_movie_catalog(&self) -> bool {
        self.components.iter().flatten().any(|s| {
            matches!(
                s,
                Segment::Token(
                    Token::MovieTitle(_, Some(_))
                        | Token::MovieOriginal(_)
                        | Token::MovieCollection(_)
                        | Token::MovieCertification,
                    _
                )
            )
        })
    }
    pub(super) fn uses_movie_title(&self) -> bool {
        self.components.iter().flatten().any(|s| {
            matches!(
                s,
                Segment::Token(Token::MovieTitle(..) | Token::MovieInitial, _)
            )
        })
    }
    pub(super) fn uses_year(&self) -> bool {
        self.components.iter().flatten().any(|s| {
            matches!(
                s,
                Segment::Token(Token::ReleaseYear, _)
                    | Segment::Token(
                        Token::MovieTitle(
                            TitleForm {
                                year: TitleYear::With,
                                ..
                            },
                            _
                        ),
                        _
                    )
            )
        })
    }
    pub(super) fn uses_edition(&self) -> bool {
        self.components
            .iter()
            .flatten()
            .any(|s| matches!(s, Segment::Token(Token::EditionTags, _)))
    }
    pub(super) fn uses_quality(&self) -> bool {
        self.components.iter().flatten().any(|s| {
            matches!(
                s,
                Segment::Token(
                    Token::QualityTitle
                        | Token::QualityFull
                        | Token::QualityProper
                        | Token::QualityReal,
                    _
                )
            )
        })
    }
    pub(super) fn uses_revision(&self) -> bool {
        self.components.iter().flatten().any(|s| {
            matches!(
                s,
                Segment::Token(
                    Token::QualityFull | Token::QualityProper | Token::QualityReal,
                    _
                )
            )
        })
    }
    pub(crate) fn uses_absolute(&self) -> bool {
        self.components
            .iter()
            .flatten()
            .any(|s| matches!(s, Segment::Token(Token::Absolute(_), _)))
    }
    pub(super) fn uses_episode_title(&self) -> bool {
        self.components
            .iter()
            .flatten()
            .any(|segment| matches!(segment, Segment::Token(Token::EpisodeTitle { .. }, _)))
    }
    pub(super) fn uses_air_date(&self) -> bool {
        self.components
            .iter()
            .flatten()
            .any(|s| matches!(s, Segment::Token(Token::AirDate, _)))
    }
    /// Whether a name needs facts that only the file itself can tell.
    pub(super) fn uses_media(&self) -> bool {
        self.components
            .iter()
            .flatten()
            .any(|s| matches!(s, Segment::Token(Token::Media(_), _)))
    }
    pub(super) fn uses_custom_formats(&self) -> bool {
        self.components
            .iter()
            .flatten()
            .any(|s| matches!(s, Segment::Token(Token::CustomFormats { .. }, _)))
    }
}

/// Turns `Title (YEAR) end` into `Title end`: the brackets around a year become plain text.
fn drop_year_brackets(level: &mut Vec<Segment>) {
    let mut at = 1;
    while at + 1 < level.len() {
        let joined = match &level[at - 1..=at + 1] {
            [
                Segment::Literal(before),
                Segment::Token(Token::ReleaseYear | Token::SeriesYear, _),
                Segment::Literal(after),
            ] => {
                let (mut left, mut right) = (before.as_str(), after.as_str());
                // Brackets can be nested, as in `([YEAR])`.
                while let Some(outer) =
                    [('(', ')'), ('[', ']'), ('{', '}')]
                        .into_iter()
                        .find_map(|(open, close)| {
                            Some((
                                left.trim_end().strip_suffix(open)?,
                                right.trim_start().strip_prefix(close)?,
                            ))
                        })
                {
                    (left, right) = outer;
                }
                (left.len() < before.len()).then(|| {
                    const SEPARATORS: [char; 4] = [' ', '.', '-', '_'];
                    if at == 1 && left.trim().is_empty() {
                        right = right.trim_start_matches(SEPARATORS);
                    } else {
                        // `A - (YEAR) - B` keeps one of the two separators.
                        let end = left.trim_end_matches(SEPARATORS).len();
                        right = right.strip_prefix(&left[end..]).unwrap_or(right);
                        if left.ends_with(' ') {
                            right = right.trim_start();
                        }
                    }
                    format!("{left}{right}")
                })
            }
            _ => None,
        };
        match joined {
            // The joined text can stand before another year, so this position is read again.
            Some(text) => {
                level.splice(at - 1..=at + 1, [Segment::Literal(text)]);
            }
            None => at += 1,
        }
    }
}

pub fn parse(field: TemplateField, raw: &str) -> Result<Template, TemplateError> {
    if raw.is_empty() {
        return Err(TemplateError::Empty);
    }
    if raw.len() > MAX_TEMPLATE_BYTES {
        return Err(TemplateError::TooLong);
    }
    let mut components: Vec<Vec<Segment>> = vec![Vec::new()];
    let mut literal = String::new();
    let mut in_token = false;
    let mut token_text = String::new();
    // `{imdb-{ImdbId}}`: the text before the inner token, then the inner token itself.
    let mut outer: Option<String> = None;
    let mut inner: Option<String> = None;
    for c in raw.chars() {
        match c {
            '{' if !in_token => {
                if !literal.is_empty() {
                    components
                        .last_mut()
                        .expect("components always has one entry")
                        .push(Segment::Literal(std::mem::take(&mut literal)));
                }
                in_token = true;
                token_text.clear();
            }
            '{' if outer.is_none() => outer = Some(std::mem::take(&mut token_text)),
            '{' => return Err(TemplateError::NestedBraces),
            '}' if outer.is_some() && inner.is_none() => {
                inner = Some(std::mem::take(&mut token_text));
            }
            '}' if in_token => {
                let named = inner.take().unwrap_or_else(|| token_text.clone());
                let (token, mut style) = parse_token(&named)?;
                if let Some(before) = outer.take() {
                    // `{{Series Title}}` adds nothing around the value: a slip, not a decoration.
                    if before.is_empty() && token_text.is_empty() {
                        return Err(TemplateError::UnbalancedBraces);
                    }
                    if before.contains('/') || token_text.contains('/') {
                        return Err(TemplateError::NestedBraces);
                    }
                    if before
                        .chars()
                        .chain(token_text.chars())
                        .any(char::is_control)
                    {
                        return Err(TemplateError::IllegalLiteralCharacter);
                    }
                    style.prefix = format!("{{{before}{}", style.prefix);
                    style.suffix = format!("{}{token_text}}}", style.suffix);
                }
                if token.domain().is_some_and(|d| d != field.domain()) {
                    return Err(TemplateError::WrongDomain(format!("{{{named}}}")));
                }
                if !field.allows(&token) {
                    return Err(TemplateError::NotAllowedInField(format!("{{{named}}}")));
                }
                components
                    .last_mut()
                    .expect("components always has one entry")
                    .push(Segment::Token(token, style));
                in_token = false;
            }
            '}' => return Err(TemplateError::UnbalancedBraces),
            '/' if !in_token => {
                if field.kind() == FieldKind::Filename {
                    return Err(TemplateError::PathSeparatorInFilename);
                }
                if !literal.is_empty() {
                    components
                        .last_mut()
                        .expect("components always has one entry")
                        .push(Segment::Literal(std::mem::take(&mut literal)));
                }
                components.push(Vec::new());
            }
            _ if in_token => token_text.push(c),
            _ => {
                // Operator-authored literal text is trusted less than fact-derived
                // substitutions get sanitized to; reject control characters up
                // front rather than letting them reach a rendered path unchanged.
                if c.is_control() {
                    return Err(TemplateError::IllegalLiteralCharacter);
                }
                literal.push(c);
            }
        }
    }
    if in_token {
        return Err(TemplateError::UnbalancedBraces);
    }
    if !literal.is_empty() {
        components
            .last_mut()
            .expect("components always has one entry")
            .push(Segment::Literal(literal));
    }
    for component in &components {
        if component.is_empty() {
            return Err(TemplateError::EmptyPathComponent);
        }
        if let [Segment::Literal(text)] = component.as_slice()
            && trim_edges(text).is_empty()
        {
            return Err(TemplateError::EmptyPathComponent);
        }
    }
    Ok(Template {
        domain: field.domain(),
        components,
    })
}

/// Naming facts of a series or movie beyond its title.
#[derive(Debug, Clone, Default)]
pub struct ItemNamingFacts {
    /// A series' first year. A movie's is `release_year`.
    pub year: Option<i64>,
    pub tvdb_id: Option<i64>,
    pub tmdb_id: Option<i64>,
    pub imdb_id: Option<String>,
}
/// Naming facts of the release a file came from.
#[derive(Debug, Clone, Default)]
pub struct ReleaseNamingFacts {
    pub group: Option<String>,
    pub(crate) filename: Option<String>,
    /// The release name, or the name the file had when no release is known.
    pub title: Option<String>,
    /// What the file contains, as far as it was measured.
    pub media: MediaNamingFacts,
    /// Optional TVMaze series ID (stored here so external `ItemNamingFacts`/`EpisodeNamingFacts`
    /// struct literals remain source-compatible).
    pub(crate) tvmaze_id: Option<i64>,
    pub(crate) season_title: Option<String>,
    pub(crate) release_hash: Option<String>,
}
impl ReleaseNamingFacts {
    /// `title` may still be a file name.
    pub fn new(
        title: Option<String>,
        group: Option<String>,
        media: Option<MediaNamingFacts>,
    ) -> Self {
        let stem = |title: String| match title.rsplit_once('.') {
            Some((stem, extension))
                if !stem.is_empty()
                    && crate::search::downloaded::scan_extension_supported(extension, false) =>
            {
                stem.to_owned()
            }
            _ => title,
        };
        Self {
            group,
            title: title.map(stem),
            filename: None,
            media: media.unwrap_or_default(),
            tvmaze_id: None,
            ..Self::default()
        }
    }
    pub(crate) fn with_season(mut self, title: Option<String>) -> Self {
        self.season_title = title;
        self
    }
    pub(crate) fn with_filename(mut self, path: &str) -> Self {
        let name = path.rsplit(['/', '\\']).next().unwrap_or_default();
        self.filename = std::path::Path::new(name)
            .file_stem()
            .and_then(|s| s.to_str())
            .map(str::to_owned);
        self
    }
    pub(crate) fn with_tvmaze_id(mut self, tvmaze_id: Option<i64>) -> Self {
        self.tvmaze_id = tvmaze_id;
        self
    }
}
/// Trusted single-episode naming facts. The renderer performs no lookups; the
/// caller is responsible for sourcing these from the database.
#[derive(Debug, Clone)]
pub struct EpisodeNamingFacts {
    pub series_title: String,
    pub anime: bool,
    pub season: i64,
    pub episode: i64,
    pub episode_title: Option<String>,
    pub quality_title: String,
    pub revision: Option<crate::media_files::FileRevision>,
    /// Already matched, rename-enabled names; selection is independent of profile scores.
    pub custom_formats: Vec<String>,
    pub air_date: Option<String>,
    pub item: ItemNamingFacts,
    pub release: ReleaseNamingFacts,
}
#[derive(Debug, Clone, Default)]
pub struct MovieCatalog {
    pub original: Option<String>,
    pub collection: Option<String>,
    pub certification: Option<String>,
    pub translations: Vec<crate::metadata::TitleTranslation>,
}
/// Trusted single-movie naming facts.
#[derive(Debug, Clone)]
pub struct MovieNamingFacts {
    pub catalog: MovieCatalog,
    pub movie_title: String,
    pub release_year: Option<i64>,
    pub edition: Option<String>,
    pub quality_title: String,
    pub revision: Option<crate::media_files::FileRevision>,
    /// Already matched, rename-enabled names; selection is independent of profile scores.
    pub custom_formats: Vec<String>,
    pub item: ItemNamingFacts,
    pub release: ReleaseNamingFacts,
}
#[derive(Debug, Clone, Copy)]
pub enum RenderFacts<'a> {
    Episode(&'a EpisodeNamingFacts),
    Movie(&'a MovieNamingFacts),
}
impl RenderFacts<'_> {
    fn domain(&self) -> MediaDomain {
        match self {
            Self::Episode(_) => MediaDomain::Tv,
            Self::Movie(_) => MediaDomain::Movies,
        }
    }
    fn item(&self) -> &ItemNamingFacts {
        match self {
            Self::Episode(f) => &f.item,
            Self::Movie(f) => &f.item,
        }
    }
    fn release(&self) -> &ReleaseNamingFacts {
        match self {
            Self::Episode(f) => &f.release,
            Self::Movie(f) => &f.release,
        }
    }
    fn revision(&self) -> (Option<&crate::media_files::FileRevision>, bool) {
        match self {
            Self::Episode(f) => (f.revision.as_ref(), f.anime),
            Self::Movie(f) => (f.revision.as_ref(), false),
        }
    }
}

/// The six colon_replacement variants, plus the operator-supplied text for `custom`.
#[derive(Debug, Clone, Copy)]
pub enum ColonPolicy<'a> {
    Delete,
    Dash,
    SpaceDash,
    SpaceDashSpace,
    Smart,
    Custom(&'a str),
}
#[derive(Debug, Clone, Copy)]
pub struct RenderConfig<'a> {
    pub replace_illegal_characters: bool,
    pub colon: ColonPolicy<'a>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RenderError {
    /// The `Template`'s domain does not match the supplied `RenderFacts` variant.
    DomainMismatch,
    /// A `/`, `\`, NUL or control character was substituted and
    /// `replace_illegal_characters` is false, so the render fails rather than
    /// silently letting the character split or corrupt a path component.
    IllegalCharacter,
    /// After sanitization a path component was empty, or only dots/spaces.
    EmptyComponent,
    InvalidEpisodeSet,
    NeedsPolicy,
    MissingAbsoluteNumber,
    MissingAirDate,
    MissingMembershipToken,
    ComponentTooLong,
}
impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DomainMismatch => write!(f, "facts do not match the template's media domain"),
            Self::IllegalCharacter => write!(
                f,
                "a substituted value contained an illegal character and replace_illegal_characters is disabled"
            ),
            Self::EmptyComponent => write!(f, "rendering produced an empty path component"),
            Self::InvalidEpisodeSet => {
                write!(f, "episode set is empty, inconsistent or exceeds its bound")
            }
            Self::NeedsPolicy => write!(f, "choose a multi-episode naming style"),
            Self::MissingAbsoluteNumber => {
                write!(f, "complete unique absolute numbering is required")
            }
            Self::MissingAirDate => write!(f, "complete air dates are required"),
            Self::MissingMembershipToken => {
                write!(f, "multi-episode template must identify every member")
            }
            Self::ComponentTooLong => {
                write!(f, "complete episode name exceeds the component byte limit")
            }
        }
    }
}

fn quality_full(
    title: &str,
    revision: Option<&crate::media_files::FileRevision>,
    anime: bool,
) -> String {
    [
        title,
        &quality_proper(revision, anime),
        quality_real(revision),
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join(" ")
}
fn quality_proper(revision: Option<&crate::media_files::FileRevision>, anime: bool) -> String {
    match revision.map(|r| r.version) {
        Some(version) if version > 1 && anime => format!("v{version}"),
        Some(version) if version > 1 => "Proper".into(),
        _ => String::new(),
    }
}
fn quality_real(revision: Option<&crate::media_files::FileRevision>) -> &'static str {
    if revision.is_some_and(|r| r.real > 0) {
        "REAL"
    } else {
        ""
    }
}
fn id(value: Option<i64>) -> String {
    value.map(|n| n.to_string()).unwrap_or_default()
}
fn initial(title: &str) -> String {
    let name = article_last(title);
    match name.chars().find(|c| c.is_alphanumeric()) {
        Some(c) if c.is_alphabetic() => c.to_uppercase().to_string(),
        Some(c) => c.to_string(),
        None => "_".into(),
    }
}
fn multipart_title(title: &str) -> &str {
    static PART: std::sync::LazyLock<fancy_regex::Regex> = std::sync::LazyLock::new(|| {
        fancy_regex::Regex::new(r"(?i):?\s*(?:\([0-9]+\)|\b(?:part|pt\.?)\s*[0-9]+)$")
            .expect("constant multipart suffix")
    });
    let title = title.trim();
    PART.find(title)
        .ok()
        .flatten()
        .map(|m| title[..m.start()].trim_end())
        .filter(|s| !s.is_empty())
        .unwrap_or(title)
}
fn episode_title(title: &str, clean: bool) -> String {
    if clean {
        clean_title(title)
    } else {
        title.to_owned()
    }
}
/// A value ready for a path: shaped as its token asks, then without colons and unsafe characters.
fn finished_value(
    value: &str,
    token: &Token,
    style: &Style,
    config: &RenderConfig<'_>,
) -> Result<String, RenderError> {
    let shaped = match token {
        // Case and separator are those of the token's name. A set of numbers holds the marks of the
        // template around it (`E07-E08`), which stay as they were written.
        Token::Season(_) | Token::Episode(_) | Token::Absolute(_) => value.to_owned(),
        // The usual `{Air-Date}` keeps the spaces between the dates of a set.
        Token::AirDate if style.separator == "-" => value.to_owned(),
        Token::AirDate if !style.separator.is_empty() => {
            style.shape(&value.replace('-', &style.separator))
        }
        _ => style.shape(value),
    };
    replace_illegal(
        &replace_colons(&shaped, config.colon),
        config.replace_illegal_characters,
    )
}
fn token_value(token: &Token, facts: RenderFacts<'_>) -> String {
    if let Token::CustomFormats { singular, filter } = token {
        let names = match facts {
            RenderFacts::Episode(f) => &f.custom_formats,
            RenderFacts::Movie(f) => &f.custom_formats,
        };
        let mut names = names
            .iter()
            .filter(|name| {
                if *singular {
                    !filter.trim().is_empty() && *name == filter
                } else if filter.trim().is_empty() {
                    true
                } else if let Some(excluded) = filter.strip_prefix('-') {
                    // `A, B` lists B, not ` B`: names are exact, list separators are not.
                    !excluded.split(',').any(|n| n.trim() == name.as_str())
                } else {
                    filter.split(',').any(|n| n.trim() == name.as_str())
                }
            })
            .collect::<Vec<_>>();
        names.sort();
        if *singular {
            names.truncate(1);
        }
        let value = names
            .into_iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(" ");
        return value.trim().to_owned();
    }
    match (token, facts) {
        (Token::SeriesTitle(form), RenderFacts::Episode(f)) => {
            form.write(&f.series_title, f.item.year)
        }
        (Token::SeriesInitial, RenderFacts::Episode(f)) => initial(&f.series_title),
        (Token::SeriesYear, RenderFacts::Episode(f)) => {
            f.item.year.map(|y| y.to_string()).unwrap_or_default()
        }
        (Token::Season(pad), RenderFacts::Episode(f)) => {
            format!("{:0width$}", f.season, width = *pad as usize)
        }
        (Token::Episode(pad), RenderFacts::Episode(f)) => {
            format!("{:0width$}", f.episode, width = *pad as usize)
        }
        (Token::SeasonTitle { clean }, RenderFacts::Episode(f)) => episode_title(
            f.release.season_title.as_deref().unwrap_or_default(),
            *clean,
        ),
        (Token::EpisodeTitle { clean }, RenderFacts::Episode(f)) => {
            episode_title(f.episode_title.as_deref().unwrap_or_default(), *clean)
        }
        (Token::AirDate, RenderFacts::Episode(f)) => f.air_date.clone().unwrap_or_default(),
        (Token::QualityFull, RenderFacts::Episode(f)) => {
            quality_full(&f.quality_title, f.revision.as_ref(), f.anime)
        }
        (Token::QualityFull, RenderFacts::Movie(f)) => {
            quality_full(&f.quality_title, f.revision.as_ref(), false)
        }
        (Token::QualityTitle, RenderFacts::Episode(f)) => f.quality_title.clone(),
        (Token::QualityTitle, RenderFacts::Movie(f)) => f.quality_title.clone(),
        (Token::MovieTitle(form, language), RenderFacts::Movie(f)) => {
            let title = language
                .as_ref()
                .and_then(|code| f.catalog.translations.iter().find(|t| t.language == *code))
                .map_or(f.movie_title.as_str(), |t| t.title.as_str());
            form.write(title, f.release_year)
        }
        (Token::MovieOriginal(form), RenderFacts::Movie(f)) => {
            form.write(f.catalog.original.as_deref().unwrap_or_default(), None)
        }
        (Token::MovieCollection(form), RenderFacts::Movie(f)) => {
            form.write(f.catalog.collection.as_deref().unwrap_or_default(), None)
        }
        (Token::MovieCertification, RenderFacts::Movie(f)) => {
            f.catalog.certification.clone().unwrap_or_default()
        }
        (Token::MovieInitial, RenderFacts::Movie(f)) => initial(&f.movie_title),
        (Token::ReleaseYear, RenderFacts::Movie(f)) => {
            f.release_year.map(|y| y.to_string()).unwrap_or_default()
        }
        (Token::EditionTags, RenderFacts::Movie(f)) => f.edition.clone().unwrap_or_default(),
        (Token::TvdbId, _) => id(facts.item().tvdb_id),
        (Token::TvMazeId, _) => id(facts.release().tvmaze_id),
        (Token::TmdbId, _) => id(facts.item().tmdb_id),
        (Token::ImdbId, _) => facts.item().imdb_id.clone().unwrap_or_default(),
        (Token::QualityProper, _) => {
            let (revision, anime) = facts.revision();
            quality_proper(revision, anime)
        }
        (Token::QualityReal, _) => quality_real(facts.revision().0).to_owned(),
        (Token::ReleaseGroup(default), _) => facts
            .release()
            .group
            .as_ref()
            .filter(|g| !g.is_empty())
            .unwrap_or(default)
            .clone(),
        (Token::OriginalFilename, _) => facts.release().filename.clone().unwrap_or_default(),
        (Token::OriginalTitle, _) => facts.release().title.clone().unwrap_or_default(),
        (Token::Media(media), _) => {
            media.value(&facts.release().media, facts.release().title.as_deref())
        }
        (Token::ReleaseHash, _) => facts
            .release()
            .release_hash
            .as_deref()
            .or_else(|| facts.release().title.as_deref().and_then(release_hash))
            .unwrap_or_default()
            .to_owned(),
        // Unreachable: `parse` already rejected any token whose domain doesn't
        // match the field's domain, and `render` checks the template's domain
        // against `facts` before calling this function.
        _ => unreachable!("token/facts domain mismatch should have been rejected earlier"),
    }
}
fn replace_colons(raw: &str, policy: ColonPolicy<'_>) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c != ':' {
            out.push(c);
            continue;
        }
        match policy {
            ColonPolicy::Delete => {}
            ColonPolicy::Dash => out.push('-'),
            ColonPolicy::SpaceDash => out.push_str(" -"),
            ColonPolicy::SpaceDashSpace => out.push_str(" - "),
            // A colon already followed by whitespace needs no separator of its own;
            // otherwise insert a dash so words don't run together.
            ColonPolicy::Smart => {
                if chars.peek() != Some(&' ') {
                    out.push('-');
                }
            }
            ColonPolicy::Custom(text) => out.push_str(text),
        }
    }
    out
}
fn is_illegal(c: char) -> bool {
    c.is_control() || c == '/' || c == '\\' || matches!(c, '<' | '>' | '"' | '|' | '?' | '*')
}
fn replace_illegal(raw: &str, replace: bool) -> Result<String, RenderError> {
    // A file manager would show the rest of the name reversed.
    let raw = crate::text::strip_direction_controls(raw);
    let raw = raw.as_ref();
    if !raw.chars().any(is_illegal) {
        return Ok(raw.to_owned());
    }
    if !replace {
        return Err(RenderError::IllegalCharacter);
    }
    let mut out = String::with_capacity(raw.len());
    for c in raw.chars() {
        if c == '/' || c == '\\' {
            // A hard path separator in a fact value must never create an extra
            // component; substitute a visual separator that stays inside one.
            out.push('-');
        } else if !is_illegal(c) {
            out.push(c);
        }
    }
    Ok(out)
}
fn trim_edges(s: &str) -> &str {
    s.trim_matches(|c: char| c == '.' || c == ' ')
}
pub(super) fn cap_bytes(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}
/// Preview's original-name fallback uses the source's default cleanup policy,
/// independently of the configured enabled-template policy. No I/O.
pub(super) fn preview_original_stem(raw: &str) -> Result<String, RenderError> {
    // Source-default original-name cleanup keeps a dash before an existing
    // space. Enabled native Smart has a different, already accepted contract.
    let mut cleaned = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == ':' {
            if chars.peek() == Some(&' ') {
                cleaned.push(' ');
            }
            cleaned.push('-');
        } else {
            cleaned.push(ch);
        }
    }
    finish_component(&replace_illegal(&cleaned, true)?)
}

fn finish_component(raw: &str) -> Result<String, RenderError> {
    let trimmed = trim_edges(raw);
    let capped = cap_bytes(trimmed, MAX_COMPONENT_BYTES);
    let result = trim_edges(capped);
    if result.is_empty() {
        return Err(RenderError::EmptyComponent);
    }
    Ok(result.to_owned())
}

/// Renders one filename or folder path. Folder-format output joins components with
/// `/`; filename-format output is always a single component. No I/O; the caller
/// owns turning this into an actual filesystem path (root + extension).
pub fn render(
    template: &Template,
    facts: RenderFacts<'_>,
    config: &RenderConfig<'_>,
) -> Result<String, RenderError> {
    if template
        .components
        .iter()
        .flatten()
        .any(|s| matches!(s, Segment::Token(Token::Absolute(_), _)))
    {
        return Err(RenderError::MissingAbsoluteNumber);
    }
    if template.domain != facts.domain() {
        return Err(RenderError::DomainMismatch);
    }
    let undated = match facts {
        RenderFacts::Episode(facts) => template.for_undated_series(&facts.item),
        RenderFacts::Movie(_) => None,
    };
    let template = undated.as_ref().unwrap_or(template);
    if template.components.is_empty() {
        return Err(RenderError::EmptyComponent);
    }
    let mut parts = Vec::with_capacity(template.components.len());
    for component in &template.components {
        let mut buf = String::new();
        let collapse = collapses(component);
        let squeeze = squeezes(component);
        for segment in component {
            match segment {
                Segment::Literal(text) if squeeze => {
                    let text = squeezed(text);
                    buf.push_str(joined(&buf, &text, collapse));
                }
                Segment::Literal(text) => buf.push_str(joined(&buf, text, collapse)),
                Segment::Token(token, style) => {
                    let mut value =
                        finished_value(&token_value(token, facts), token, style, config)?;
                    if squeeze && !token.writes_marks(style) {
                        value = squeezed(&value);
                    }
                    // Conditional punctuation applies after sanitization: a name made
                    // entirely of removed characters must not leave empty brackets.
                    if collapse && value.trim().is_empty() {
                        continue;
                    }
                    if collapse {
                        buf.push_str(joined(&buf, &style.prefix, true));
                        buf.push_str(joined(
                            &buf,
                            value.trim(),
                            squeeze && !token.writes_marks(style),
                        ));
                    } else {
                        buf.push_str(&value);
                    }
                    buf.push_str(&style.suffix);
                }
            }
        }
        if collapse {
            buf = buf.trim_matches([' ', '.', '-', '_']).to_owned();
        }
        // In a multi-level folder format such as `{Movie Collection}/{Movie Title} ({Release Year})`,
        // an optional-only level whose facts are absent is dropped rather than failing the render.
        if template.components.len() > 1 && collapse && trim_edges(&buf).is_empty() {
            continue;
        }
        parts.push(finish_component(&buf)?);
    }
    if parts.is_empty() {
        return Err(RenderError::EmptyComponent);
    }
    Ok(parts.join("/"))
}

/// Maximum facts accepted for one physical file, before sorting or allocating output.
pub const MAX_EPISODE_MEMBERS: usize = 20_000;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i64)]
pub enum MultiEpisodeStyle {
    Extend = 0,
    Duplicate = 1,
    Repeat = 2,
    Scene = 3,
    Range = 4,
    PrefixedRange = 5,
}
impl TryFrom<i64> for MultiEpisodeStyle {
    type Error = RenderError;
    fn try_from(value: i64) -> Result<Self, Self::Error> {
        match value {
            0 => Ok(Self::Extend),
            1 => Ok(Self::Duplicate),
            2 => Ok(Self::Repeat),
            3 => Ok(Self::Scene),
            4 => Ok(Self::Range),
            5 => Ok(Self::PrefixedRange),
            _ => Err(RenderError::NeedsPolicy),
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EpisodeMemberNamingFacts {
    pub episode_id: i64,
    pub season: i64,
    pub episode: i64,
    pub title: Option<String>,
    pub air_date: Option<String>,
    pub absolute_episode_number: Option<i64>,
}
/// One physical file, one series, complete member facts. No member acts as naming authority.
#[derive(Debug, Clone)]
pub struct EpisodeSetNamingFacts {
    pub series_title: String,
    pub anime: bool,
    pub members: Vec<EpisodeMemberNamingFacts>,
    pub quality_title: String,
    pub revision: Option<crate::media_files::FileRevision>,
    pub custom_formats: Vec<String>,
    pub item: ItemNamingFacts,
    pub release: ReleaseNamingFacts,
}
impl EpisodeSetNamingFacts {
    pub fn from_single(f: &EpisodeNamingFacts, absolute_episode_number: Option<i64>) -> Self {
        Self {
            series_title: f.series_title.clone(),
            anime: f.anime,
            members: vec![EpisodeMemberNamingFacts {
                episode_id: 1,
                season: f.season,
                episode: f.episode,
                title: f.episode_title.clone(),
                air_date: f.air_date.clone(),
                absolute_episode_number,
            }],
            quality_title: f.quality_title.clone(),
            revision: f.revision.clone(),
            custom_formats: f.custom_formats.clone(),
            item: f.item.clone(),
            release: f.release.clone(),
        }
    }
    fn ordered(&self) -> Result<Vec<&EpisodeMemberNamingFacts>, RenderError> {
        if self.members.is_empty()
            || self.members.len() > MAX_EPISODE_MEMBERS
            || self.series_title.len() > 4096
            || self.quality_title.len() > 4096
            || self.custom_formats.len() > 256
            || self.custom_formats.iter().any(|s| s.len() > 4096)
        {
            return Err(RenderError::InvalidEpisodeSet);
        }
        let mut ids = std::collections::BTreeMap::new();
        for member in &self.members {
            if member.episode_id <= 0
                || member.season < 0
                || member.episode < 0
                || member.title.as_ref().is_some_and(|s| s.len() > 4096)
                || member.air_date.as_ref().is_some_and(|s| s.len() > 32)
            {
                return Err(RenderError::InvalidEpisodeSet);
            }
            if let Some(previous) = ids.insert(member.episode_id, member)
                && previous != member
            {
                return Err(RenderError::InvalidEpisodeSet);
            }
        }
        let mut members = ids.into_values().collect::<Vec<_>>();
        members.sort_by_key(|m| (m.season, m.episode, m.episode_id));
        if members
            .windows(2)
            .any(|w| w[0].season != w[1].season || w[0].episode == w[1].episode)
        {
            return Err(RenderError::InvalidEpisodeSet);
        }
        Ok(members)
    }
}
fn bounded_push(out: &mut String, value: &str) -> Result<(), RenderError> {
    if out.len().saturating_add(value.len()) > MAX_COMPONENT_BYTES {
        return Err(RenderError::ComponentTooLong);
    }
    out.push_str(value);
    Ok(())
}
fn member_numbers(
    values: &[i64],
    pad: u8,
    prefix: &str,
    style: MultiEpisodeStyle,
    duplicate_separator: &str,
) -> Result<String, RenderError> {
    let number = |v: i64| format!("{v:0width$}", width = pad as usize);
    let mut out = number(values[0]);
    let mut i = 1;
    while i < values.len() {
        let adjacent = values[i - 1].checked_add(1) == Some(values[i]);
        if matches!(
            style,
            MultiEpisodeStyle::Range | MultiEpisodeStyle::PrefixedRange
        ) && adjacent
        {
            let mut end = i;
            while end + 1 < values.len() && values[end].checked_add(1) == Some(values[end + 1]) {
                end += 1;
            }
            bounded_push(&mut out, "-")?;
            if style == MultiEpisodeStyle::PrefixedRange {
                bounded_push(&mut out, prefix)?;
            }
            bounded_push(&mut out, &number(values[end]))?;
            i = end + 1;
            continue;
        }
        let separator = match style {
            MultiEpisodeStyle::Duplicate => duplicate_separator,
            MultiEpisodeStyle::Repeat if !prefix.is_empty() => "",
            MultiEpisodeStyle::Scene => "-",
            _ if !adjacent => "+",
            _ => "-",
        };
        bounded_push(&mut out, separator)?;
        if matches!(
            style,
            MultiEpisodeStyle::Repeat | MultiEpisodeStyle::Scene | MultiEpisodeStyle::PrefixedRange
        ) {
            bounded_push(&mut out, prefix)?;
        }
        bounded_push(&mut out, &number(values[i]))?;
        i += 1;
    }
    Ok(out)
}
/// Complete set rendering never truncates identity. Gaps separate runs with `+`; a
/// range never claims a missing episode. Existing singleton render remains unchanged.
pub fn render_episode_set(
    template: &Template,
    facts: &EpisodeSetNamingFacts,
    style: Option<MultiEpisodeStyle>,
    config: &RenderConfig<'_>,
) -> Result<String, RenderError> {
    if template.domain != MediaDomain::Tv || template.components.len() != 1 {
        return Err(RenderError::DomainMismatch);
    }
    let members = facts.ordered()?;
    let multi = members.len() > 1;
    let style = if multi {
        style.ok_or(RenderError::NeedsPolicy)?
    } else {
        MultiEpisodeStyle::Extend
    };
    let undated = template.for_undated_series(&facts.item);
    let template = undated.as_ref().unwrap_or(template);
    let component = template
        .components
        .first()
        .ok_or(RenderError::EmptyComponent)?;
    if multi
        && !component.iter().any(|s| {
            matches!(
                s,
                Segment::Token(Token::Episode(_) | Token::Absolute(_) | Token::AirDate, _)
            )
        })
    {
        return Err(RenderError::MissingMembershipToken);
    }
    let collapse = collapses(component);
    let squeeze = squeezes(component);
    let first = members[0];
    let single = EpisodeNamingFacts {
        series_title: facts.series_title.clone(),
        anime: facts.anime,
        season: first.season,
        episode: first.episode,
        episode_title: first.title.clone(),
        quality_title: facts.quality_title.clone(),
        revision: facts.revision.clone(),
        custom_formats: facts.custom_formats.clone(),
        air_date: first.air_date.clone(),
        item: facts.item.clone(),
        release: facts.release.clone(),
    };
    if !multi
        && !component
            .iter()
            .any(|s| matches!(s, Segment::Token(Token::Absolute(_), _)))
    {
        return render(template, RenderFacts::Episode(&single), config);
    }
    let mut expanded = component.clone();
    // Duplicate the bounded season/episode block, including its alphabetic season
    // prefix and the separator before it. Parsing supplied the structural boundary.
    if multi && style == MultiEpisodeStyle::Duplicate {
        let mut i = 0;
        while i + 2 < expanded.len() {
            let block = match (&expanded[i], &expanded[i + 1], &expanded[i + 2]) {
                // Punctuation inside the braces belongs to the token, which is then not repeated.
                (
                    Segment::Token(Token::Season(sp), season),
                    Segment::Literal(join),
                    Segment::Token(Token::Episode(ep), episode),
                ) if [season, episode]
                    .iter()
                    .all(|s| s.prefix.is_empty() && s.suffix.is_empty()) =>
                {
                    Some((*sp, join.clone(), *ep))
                }
                _ => None,
            };
            if let Some((sp, join, ep)) = block {
                let (prefix, separator) = if i > 0 {
                    if let Segment::Literal(before) = &mut expanded[i - 1] {
                        let cut = before
                            .trim_end_matches(|c: char| c.is_ascii_alphabetic())
                            .len();
                        let prefix = before[cut..].to_owned();
                        before.truncate(cut);
                        let sep = before
                            .chars()
                            .rev()
                            .take_while(|c| matches!(c, ' ' | '.' | '-' | '_'))
                            .collect::<String>()
                            .chars()
                            .rev()
                            .collect::<String>();
                        (prefix, if sep.is_empty() { "-".into() } else { sep })
                    } else {
                        (String::new(), "-".into())
                    }
                } else {
                    (String::new(), "-".into())
                };
                let mut block = String::new();
                for (n, m) in members.iter().enumerate() {
                    if n > 0 {
                        bounded_push(&mut block, &separator)?;
                    }
                    bounded_push(
                        &mut block,
                        &format!(
                            "{prefix}{:0sw$}{join}{:0ew$}",
                            m.season,
                            m.episode,
                            sw = sp as usize,
                            ew = ep as usize
                        ),
                    )?;
                }
                expanded.splice(i..=i + 2, [Segment::Literal(block)]);
            }
            i += 1;
        }
    }
    let mut out = String::new();
    for (i, segment) in expanded.iter().enumerate() {
        let (value, conditional) = match segment {
            Segment::Literal(text) if squeeze => (squeezed(text), None),
            Segment::Literal(text) => (text.clone(), None),
            Segment::Token(token, style_of) => {
                let prefix = if i > 0 {
                    if let Segment::Literal(text) = &expanded[i - 1] {
                        let cut = text
                            .trim_end_matches(|c: char| c.is_ascii_alphabetic())
                            .len();
                        &text[cut..]
                    } else {
                        ""
                    }
                } else {
                    ""
                };
                let value = match token {
                    Token::Episode(pad) => member_numbers(
                        &members.iter().map(|m| m.episode).collect::<Vec<_>>(),
                        *pad,
                        prefix,
                        style,
                        "-",
                    )?,
                    Token::Absolute(pad) => {
                        let values = members
                            .iter()
                            .map(|m| {
                                m.absolute_episode_number
                                    .filter(|n| *n >= 0)
                                    .ok_or(RenderError::MissingAbsoluteNumber)
                            })
                            .collect::<Result<Vec<_>, _>>()?;
                        if values.windows(2).any(|w| w[0] >= w[1]) {
                            return Err(RenderError::MissingAbsoluteNumber);
                        }
                        let separator = if i > 0 {
                            if let Segment::Literal(text) = &expanded[i - 1] {
                                if text.ends_with(" - ") { " - " } else { "-" }
                            } else {
                                "-"
                            }
                        } else {
                            "-"
                        };
                        member_numbers(&values, *pad, prefix, style, separator)?
                    }
                    Token::EpisodeTitle { .. } | Token::AirDate => {
                        let mut values = std::collections::BTreeSet::new();
                        let mut joined = String::new();
                        // A suffix alone does not establish a shared story.
                        let mut parts = std::collections::BTreeMap::new();
                        if multi && matches!(token, Token::EpisodeTitle { .. }) {
                            for title in members.iter().filter_map(|m| m.title.as_deref()) {
                                let base = multipart_title(title);
                                if base != title.trim() {
                                    parts
                                        .entry(base)
                                        .or_insert_with(std::collections::BTreeSet::new)
                                        .insert(title.trim());
                                }
                            }
                        }
                        for m in &members {
                            let value = if matches!(token, Token::AirDate) {
                                m.air_date
                                    .as_deref()
                                    .filter(|s| valid_air_date(s))
                                    .ok_or(RenderError::MissingAirDate)?
                            } else {
                                let title = m.title.as_deref().unwrap_or("");
                                let base = multipart_title(title);
                                if parts.get(base).is_some_and(|labels| labels.len() > 1) {
                                    base
                                } else {
                                    title
                                }
                            };
                            if !value.is_empty() && values.insert(value) {
                                // A limit on the token applies to all titles together, below.
                                if joined.len() + value.len() > MAX_COMPONENT_BYTES
                                    && style_of.limit == 0
                                {
                                    return Err(RenderError::ComponentTooLong);
                                }
                                if !joined.is_empty() {
                                    joined.push_str(" + ");
                                }
                                joined.push_str(value);
                            }
                        }
                        // A date-only template cannot distinguish two episodes aired the
                        // same day; require an episode/absolute token in that case.
                        if matches!(token, Token::AirDate)
                            && values.len() != members.len()
                            && !component.iter().any(|s| {
                                matches!(
                                    s,
                                    Segment::Token(Token::Episode(_) | Token::Absolute(_), _)
                                )
                            })
                        {
                            return Err(RenderError::MissingMembershipToken);
                        }
                        match token {
                            Token::EpisodeTitle { clean } => episode_title(&joined, *clean),
                            _ => joined,
                        }
                    }
                    _ => token_value(token, RenderFacts::Episode(&single)),
                };
                let marks = token.writes_marks(style_of);
                let mut value = finished_value(&value, token, style_of, config)?;
                if squeeze && !marks {
                    value = squeezed(&value);
                }
                (value, Some((style_of, marks)))
            }
        };
        match conditional {
            Some(_) if collapse && value.trim().is_empty() => {}
            Some((style, marks)) => {
                let prefix = joined(&out, &style.prefix, collapse);
                bounded_push(&mut out, prefix)?;
                let value = if collapse { value.trim() } else { &value };
                let value = joined(&out, value, squeeze && !marks);
                bounded_push(&mut out, value)?;
                bounded_push(&mut out, &style.suffix)?;
            }
            None => {
                let value = joined(&out, &value, collapse);
                bounded_push(&mut out, value)?;
            }
        }
    }
    if collapse {
        out = out.trim_matches([' ', '.', '-', '_']).to_owned();
    }
    let out = replace_illegal(&out, config.replace_illegal_characters)?;
    finish_component(&out)
}
fn valid_air_date(value: &str) -> bool {
    value.len() == 10 && chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d").is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn episode_facts() -> EpisodeNamingFacts {
        EpisodeNamingFacts {
            series_title: "Halcyon Vale".into(),
            anime: false,
            season: 3,
            episode: 7,
            episode_title: Some("The Long Dark".into()),
            quality_title: "WEBDL-1080p".into(),
            revision: None,
            custom_formats: vec![],
            air_date: Some("2024-05-14".into()),
            item: ItemNamingFacts::default(),
            release: ReleaseNamingFacts::default(),
        }
    }
    fn movie_facts() -> MovieNamingFacts {
        MovieNamingFacts {
            catalog: MovieCatalog {
                certification: Some("PG-13".into()),
                collection: Some("The Harbor Collection".into()),
                ..Default::default()
            },
            movie_title: "The Wandering Harbor".into(),
            release_year: Some(2023),
            edition: Some("Director's Cut".into()),
            quality_title: "Bluray-1080p".into(),
            revision: None,
            custom_formats: vec![],
            item: ItemNamingFacts::default(),
            release: ReleaseNamingFacts::default(),
        }
    }
    fn cfg(replace: bool, colon: ColonPolicy<'_>) -> RenderConfig<'_> {
        RenderConfig {
            replace_illegal_characters: replace,
            colon,
        }
    }

    #[test]
    fn upstream_formats_render() {
        let mut episode = episode_facts();
        episode.series_title = "The Vale's End".into();
        episode.item = ItemNamingFacts {
            year: Some(2022),
            tvdb_id: Some(77),
            tmdb_id: None,
            imdb_id: Some("tt0012345".into()),
        };
        episode.release = ReleaseNamingFacts::new(
            Some("[HRBR] Vale - 07 [1A2B3C4D].mkv".into()),
            Some("HRBR".into()),
            None,
        );
        let mut movie = movie_facts();
        movie.item = ItemNamingFacts {
            tmdb_id: Some(88),
            imdb_id: Some("tt0054321".into()),
            ..Default::default()
        };
        movie.release.group = Some("HRBR".into());
        let config = cfg(true, ColonPolicy::Dash);
        use TemplateField::*;
        for (field, input, expected) in [
            (SeasonFolder, "Season {season}", "Season 3"),
            (StandardEpisode, "{season}x{episode}", "3x7"),
            (SeriesFolder, "{Series TitleYear}", "The Vale's End (2022)"),
            (
                SeriesFolder,
                "{Series Title} ({Series Year})",
                "The Vale's End (2022)",
            ),
            (
                SeriesFolder,
                "{Series CleanTitleYear}",
                "The Vales End 2022",
            ),
            (
                SeriesFolder,
                "{Series TitleTheYear}",
                "Vale's End, The (2022)",
            ),
            (SeriesFolder, "{Series.Title}", "The.Vale's.End"),
            (SeriesFolder, "{series_title}", "the_vale's_end"),
            (
                SeriesFolder,
                "{Series Title} {tvdb-{TvdbId}}",
                "The Vale's End {tvdb-77}",
            ),
            (
                SeriesFolder,
                "{Series TitleFirstCharacter}/{Series Title}",
                "V/The Vale's End",
            ),
            (
                StandardEpisode,
                "{Series TitleYear} - S{season:00}E{episode:00} - {Episode CleanTitle:90} [{Custom Formats }{Quality Full}]{-Release Group}",
                "The Vale's End (2022) - S03E07 - The Long Dark [WEBDL-1080p]-HRBR",
            ),
            (
                StandardEpisode,
                "{season}{episode} {Episode Title:10} [x]",
                "37 The Lon... [x]",
            ),
            // A name never ends in dots, so the mark of a cut goes too.
            (
                StandardEpisode,
                "{season}{episode} {Episode Title:10}",
                "37 The Lon",
            ),
            (
                StandardEpisode,
                "{season}{episode} {Episode Title:-10}",
                "37 ...ng Dark",
            ),
            (
                StandardEpisode,
                "{season}{episode} [{Release Hash}]",
                "37 [1A2B3C4D]",
            ),
            (StandardEpisode, "{Air Date}", "2024 05 14"),
            (
                StandardEpisode,
                "{Original Title}",
                "[HRBR] Vale - 07 [1A2B3C4D]",
            ),
            (
                StandardMovie,
                "{Movie Title} ({Release Year}) {imdb-{ImdbId}} {edition-{Edition Tags}} {[Quality Full]}{-Release Group}",
                "The Wandering Harbor (2023) {imdb-tt0054321} {edition-Director's Cut} [Bluray-1080p]-HRBR",
            ),
            (
                MovieFolder,
                "{Movie TitleThe} {tmdb-{TmdbId}}",
                "Wandering Harbor, The {tmdb-88}",
            ),
        ] {
            let facts = if field.domain() == MediaDomain::Tv {
                RenderFacts::Episode(&episode)
            } else {
                RenderFacts::Movie(&movie)
            };
            let template = parse(field, input).unwrap_or_else(|e| panic!("{input}: {e}"));
            assert_eq!(
                render(&template, facts, &config).as_deref(),
                Ok(expected),
                "{input}"
            );
        }
        // Without a value, a token takes its decoration with it.
        movie.item = ItemNamingFacts::default();
        movie.release = ReleaseNamingFacts::default();
        movie.edition = None;
        for input in [
            "{Movie Title} {imdb-{ImdbId}} {edition-{Edition Tags}} {[Quality Proper]}{-Release Group}",
            "{Movie Title} - {TmdbId}",
        ] {
            assert_eq!(
                render(
                    &parse(StandardMovie, input).unwrap(),
                    RenderFacts::Movie(&movie),
                    &config
                )
                .as_deref(),
                Ok("The Wandering Harbor"),
                "{input}"
            );
        }
        // A year that the title already carries is not repeated.
        episode.series_title = "Vale (2019)".into();
        for (input, expected) in [
            ("{Series TitleYear}", "Vale (2019)"),
            ("{Series TitleWithoutYear}", "Vale"),
            ("{Series CleanTitle}", "Vale 2019"),
        ] {
            assert_eq!(
                render(
                    &parse(SeriesFolder, input).unwrap(),
                    RenderFacts::Episode(&episode),
                    &config
                )
                .as_deref(),
                Ok(expected),
                "{input}"
            );
        }
    }

    #[test]
    fn movie_range_tokens_use_probed_dolby_vision() {
        let template = parse(
            TemplateField::StandardMovie,
            "{Movie Title}{[MediaInfo VideoDynamicRange]}{[MediaInfo VideoDynamicRangeType]}",
        )
        .unwrap();
        let mut movie = movie_facts();
        let probe = crate::media_files::probe::parse(
            br#"{"streams":[{"codec_type":"video","side_data_list":[{
                "side_data_type":"DOVI configuration record","rpu_present_flag":1,
                "dv_bl_signal_compatibility_id":1}]}]}"#,
        )
        .unwrap();
        movie.release.media =
            MediaNamingFacts::read(&probe.normalized_info("movies").unwrap()).unwrap();
        assert_eq!(
            render(
                &template,
                RenderFacts::Movie(&movie),
                &cfg(true, ColonPolicy::Dash)
            )
            .as_deref(),
            Ok("The Wandering Harbor[HDR][DV HDR10]")
        );
    }

    /// The naming schemes of the TRaSH guides, as people paste them (#361).
    #[test]
    fn community_schemes_render_with_and_without_media_facts() {
        use TemplateField::*;
        let mut episode = episode_facts();
        episode.item.year = Some(2022);
        episode.custom_formats = vec!["AMZN".into()];
        episode.release = ReleaseNamingFacts::new(
            Some("Halcyon.Vale.S03E07.1080p.WEB-DL.x264-HRBR".into()),
            Some("HRBR".into()),
            Some(MediaNamingFacts::example()),
        );
        let mut movie = movie_facts();
        movie.item.imdb_id = Some("tt0054321".into());
        movie.release = ReleaseNamingFacts::new(
            Some("The.Wandering.Harbor.2023.3D.1080p.BluRay-HRBR".into()),
            Some("HRBR".into()),
            Some(MediaNamingFacts::example()),
        );
        let config = cfg(true, ColonPolicy::Dash);
        let standard = "{Series TitleYear} - S{season:00}E{episode:00} - {Episode CleanTitle:90} [{Custom Formats }{Quality Full}]{[MediaInfo VideoDynamicRangeType]}{[Mediainfo AudioCodec}{ Mediainfo AudioChannels]}{[MediaInfo VideoCodec]}{-Release Group}";
        let daily = "{Series TitleYear} - {Air-Date} - {Episode CleanTitle:90} [{Custom Formats }{Quality Full}]{[MediaInfo VideoDynamicRangeType]}{[Mediainfo AudioCodec}{ Mediainfo AudioChannels]}{[MediaInfo VideoCodec]}{-Release Group}";
        let anime = "{Series TitleYear} - S{season:00}E{episode:00} - {absolute:000} - {Episode CleanTitle:90} [{Custom Formats }{Quality Full}]{[MediaInfo VideoDynamicRangeType]}[{MediaInfo VideoBitDepth}bit]{[MediaInfo VideoCodec]}[{Mediainfo AudioCodec} { Mediainfo AudioChannels}]{MediaInfo AudioLanguages}{-Release Group}";
        let film = "{Movie CleanTitle} {(Release Year)} {imdb-{ImdbId}} - {edition-{Edition Tags}} {[Custom Formats]}{[Quality Full]}{[MediaInfo 3D]}{[MediaInfo VideoDynamicRangeType]}{[Mediainfo AudioCodec}{ Mediainfo AudioChannels]}{[Mediainfo VideoCodec]}{-Release Group}";
        for (field, input, measured, unmeasured) in [
            (
                StandardEpisode,
                standard,
                "Halcyon Vale (2022) - S03E07 - The Long Dark [AMZN WEBDL-1080p][DV HDR10][DTS 5.1][x264]-HRBR",
                "Halcyon Vale (2022) - S03E07 - The Long Dark [AMZN WEBDL-1080p]-HRBR",
            ),
            (
                DailyEpisode,
                daily,
                "Halcyon Vale (2022) - 2024-05-14 - The Long Dark [AMZN WEBDL-1080p][DV HDR10][DTS 5.1][x264]-HRBR",
                "Halcyon Vale (2022) - 2024-05-14 - The Long Dark [AMZN WEBDL-1080p]-HRBR",
            ),
            (
                AnimeEpisode,
                anime,
                "Halcyon Vale (2022) - S03E07 - 043 - The Long Dark [AMZN WEBDL-1080p][DV HDR10][10bit][x264][DTS 5.1][EN+DE]-HRBR",
                // Text outside the token braces is always written, as upstream does.
                "Halcyon Vale (2022) - S03E07 - 043 - The Long Dark [AMZN WEBDL-1080p][bit][ ]-HRBR",
            ),
            (
                StandardMovie,
                film,
                "The Wandering Harbor (2023) {imdb-tt0054321} - {edition-Director's Cut} [Bluray-1080p][3D][DV HDR10][DTS 5.1][h264]-HRBR",
                "The Wandering Harbor (2023) {imdb-tt0054321} - {edition-Director's Cut} [Bluray-1080p][3D]-HRBR",
            ),
        ] {
            let template = parse(field, input).unwrap_or_else(|e| panic!("{input}: {e}"));
            assert!(template.uses_media());
            let mut names = Vec::new();
            for media in [MediaNamingFacts::example(), MediaNamingFacts::default()] {
                episode.release.media = media.clone();
                movie.release.media = media;
                names.push(if field == StandardMovie {
                    render(&template, RenderFacts::Movie(&movie), &config)
                } else {
                    let set = EpisodeSetNamingFacts::from_single(&episode, Some(43));
                    render_episode_set(&template, &set, None, &config)
                });
            }
            assert_eq!(names[0].as_deref(), Ok(measured), "{input}");
            assert_eq!(names[1].as_deref(), Ok(unmeasured), "{input}");
        }
    }

    /// Names that existing formats gave before the wider grammar stay, so no rename moves them.
    #[test]
    fn custom_format_names_keep_single_separators() {
        let mut facts = episode_facts();
        facts.episode_title = Some("Wait... What".into());
        facts.custom_formats = vec!["AMZN".into()];
        facts.item.year = Some(2022);
        let config = cfg(true, ColonPolicy::Dash);
        for (input, expected) in [
            (
                "S{season:00}E{episode:00}  {Episode Title} {Custom Formats}",
                "S03E07 Wait. What AMZN",
            ),
            (
                "S{season:00}E{episode:00}  {Episode Title}",
                "S03E07  Wait... What",
            ),
            // The mark of a cut is not a repeated separator.
            (
                "S{season:00}E{episode:00} {Episode Title:9} {Custom Formats}",
                "S03E07 Wait... AMZN",
            ),
        ] {
            let template = parse(TemplateField::StandardEpisode, input).unwrap();
            assert_eq!(
                render(&template, RenderFacts::Episode(&facts), &config).as_deref(),
                Ok(expected),
                "{input}"
            );
            let set = EpisodeSetNamingFacts::from_single(&facts, None);
            assert_eq!(
                render_episode_set(&template, &set, None, &config).as_deref(),
                Ok(expected),
                "{input}"
            );
        }
    }

    /// Only custom formats shorten separators inside a value; other optional tokens do not.
    #[test]
    fn a_title_keeps_its_leading_dots_next_to_an_optional_token() {
        let mut facts = episode_facts();
        facts.episode_title = Some("...And Found".into());
        let config = cfg(true, ColonPolicy::Dash);
        let input = "S{season:00}E{episode:00}.{Episode.Title}{-Release Group}";
        let template = parse(TemplateField::StandardEpisode, input).unwrap();
        let set = EpisodeSetNamingFacts::from_single(&facts, None);
        for name in [
            render(&template, RenderFacts::Episode(&facts), &config),
            render_episode_set(&template, &set, None, &config),
        ] {
            assert_eq!(name.as_deref(), Ok("S03E07....And.Found"));
        }
        // Several episodes take the other path, which must agree.
        let mut set = set;
        let mut second = set.members[0].clone();
        second.episode_id += 1;
        second.episode += 1;
        set.members.push(second);
        let style = Some(MultiEpisodeStyle::Extend);
        assert_eq!(
            render_episode_set(&template, &set, style, &config).as_deref(),
            Ok("S03E07-08....And.Found")
        );
    }

    #[test]
    fn multipart_labels_must_share_a_title() {
        let template = parse(
            TemplateField::StandardEpisode,
            "S{season:00}E{episode:00} {Episode Title}",
        )
        .unwrap();
        let mut set = EpisodeSetNamingFacts::from_single(&episode_facts(), None);
        let mut second = set.members[0].clone();
        second.episode_id += 1;
        second.episode += 1;
        set.members.push(second);
        for (first, second, expected) in [
            (
                "Arrival Part 1",
                "Departure Part 2",
                "Arrival Part 1 + Departure Part 2",
            ),
            (
                "Arrival (1)",
                "Departure (2)",
                "Arrival (1) + Departure (2)",
            ),
            ("Arrival (1)", "Arrival Part 2", "Arrival"),
            ("Arrival Part 1", "Arrival Part 1", "Arrival Part 1"),
        ] {
            set.members[0].title = Some(first.into());
            set.members[1].title = Some(second.into());
            let name = render_episode_set(
                &template,
                &set,
                Some(MultiEpisodeStyle::Extend),
                &cfg(true, ColonPolicy::Dash),
            )
            .unwrap();
            assert_eq!(name, format!("S03E07-08 {expected}"));
        }
    }

    #[test]
    fn an_unknown_series_year_leaves_no_brackets() {
        let mut facts = episode_facts();
        let config = cfg(true, ColonPolicy::Dash);
        for (field, input, dated, undated) in [
            (
                TemplateField::SeriesFolder,
                "{Series Title} ({Series Year})",
                "Halcyon Vale (2022)",
                "Halcyon Vale",
            ),
            (
                TemplateField::SeriesFolder,
                "{Series Year}/{Series Title}",
                "2022/Halcyon Vale",
                "Halcyon Vale",
            ),
            (
                TemplateField::StandardEpisode,
                "{Series Title} - ({Series Year}) - {season}x{episode:00}",
                "Halcyon Vale - (2022) - 3x07",
                "Halcyon Vale - 3x07",
            ),
            (
                TemplateField::StandardEpisode,
                "{Series Title}({Series Year}) - {season}x{episode:00}",
                "Halcyon Vale(2022) - 3x07",
                "Halcyon Vale - 3x07",
            ),
            (
                TemplateField::StandardEpisode,
                "({Series Year}) - {Series Title}",
                "(2022) - Halcyon Vale",
                "Halcyon Vale",
            ),
            (
                TemplateField::StandardEpisode,
                "{Series Title} ({Series Year}) - {season}x{episode:00}",
                "Halcyon Vale (2022) - 3x07",
                "Halcyon Vale - 3x07",
            ),
        ] {
            let template = parse(field, input).unwrap();
            for (year, expected) in [(Some(2022), dated), (None, undated)] {
                facts.item.year = year;
                assert_eq!(
                    render(&template, RenderFacts::Episode(&facts), &config).as_deref(),
                    Ok(expected),
                    "{input}"
                );
            }
        }
        // A folder that would only hold the year has no name, rather than the folder above it.
        let only = parse(TemplateField::SpecialsFolder, "{Series Year}").unwrap();
        facts.item.year = None;
        assert_eq!(
            render(&only, RenderFacts::Episode(&facts), &config),
            Err(RenderError::EmptyComponent)
        );
    }

    #[test]
    fn every_quality_token_loads_the_facts_it_shows() {
        for (input, revision) in [
            ("{Movie Title} {Quality Title}", false),
            ("{Movie Title} {Quality Full}", true),
            ("{Movie Title} {Quality Proper}", true),
            ("{Movie Title} {Quality Real}", true),
        ] {
            let template = parse(TemplateField::StandardMovie, input).unwrap();
            assert!(template.uses_quality(), "{input}");
            assert_eq!(template.uses_revision(), revision, "{input}");
        }
    }

    #[test]
    fn filename_and_release_identity_are_independent() {
        let mut movie = movie_facts();
        movie.release = ReleaseNamingFacts::new(Some("Scene.Title".into()), None, None)
            .with_filename(r"C:\saved\file.part.mkv");
        let template = parse(
            TemplateField::StandardMovie,
            "{Original Title} {Original Filename}{-Release Group:Default}",
        )
        .unwrap();
        assert_eq!(
            render(
                &template,
                RenderFacts::Movie(&movie),
                &cfg(true, ColonPolicy::Dash)
            )
            .unwrap(),
            "Scene.Title file.part-Default"
        );
        movie.release.group = Some("D-Z0N3".into());
        assert_eq!(
            render(
                &template,
                RenderFacts::Movie(&movie),
                &cfg(true, ColonPolicy::Dash)
            )
            .unwrap(),
            "Scene.Title file.part-D-Z0N3"
        );
    }

    #[test]
    fn media_tokens_keep_one_bracket_and_check_their_filter() {
        use TemplateField::*;
        let mut movie = movie_facts();
        movie.release.media = MediaNamingFacts::example();
        let config = cfg(true, ColonPolicy::Dash);
        for (input, expected) in [
            ("{MediaInfo AudioLanguages}", "[EN+DE]"),
            ("{[MediaInfo AudioLanguages]}", "[EN+DE]"),
            ("{MediaInfo SubtitleLanguages:-DE}x", "x"),
            ("{MediaInfo AudioLanguages:EN+}", "[EN+--]"),
            // Full includes a separate subtitle list even when its language is also in audio.
            ("{MediaInfo Full}", "h264 DTS [EN+DE] [DE]"),
            ("{MediaInfo Full:DE}", "h264 DTS [DE] [DE]"),
            ("{MediaInfo.Simple}", "h264.DTS"),
            ("{MediaInfo VideoBitDepth}bit", "10bit"),
        ] {
            assert_eq!(
                render(
                    &parse(StandardMovie, input).unwrap(),
                    RenderFacts::Movie(&movie),
                    &config
                )
                .as_deref(),
                Ok(expected),
                "{input}"
            );
        }
        for (field, input, expected) in [
            (
                StandardMovie,
                "{MediaInfo Full:english}",
                TemplateError::InvalidLanguages("{MediaInfo Full:english}".into()),
            ),
            (
                StandardMovie,
                "{MediaInfo VideoCodec:9}",
                TemplateError::UnknownToken("{MediaInfo VideoCodec:9}".into()),
            ),
            (
                MovieFolder,
                "{MediaInfo VideoCodec}",
                TemplateError::NotAllowedInField("{MediaInfo VideoCodec}".into()),
            ),
            (
                StandardEpisode,
                "{MediaInfo 3D}",
                TemplateError::WrongDomain("{MediaInfo 3D}".into()),
            ),
        ] {
            assert_eq!(parse(field, input).unwrap_err(), expected, "{input}");
        }
    }

    #[test]
    fn unsupported_token_forms_are_named() {
        use TemplateField::*;
        for (field, input, expected) in [
            (
                StandardMovie,
                "{a {b {ImdbId}}}",
                TemplateError::NestedBraces,
            ),
            (
                StandardMovie,
                "{imdb-{ImdbId}",
                TemplateError::UnbalancedBraces,
            ),
            (
                StandardEpisode,
                "{Episode Title:2}",
                TemplateError::InvalidLength("{Episode Title:2}".into()),
            ),
            (
                StandardEpisode,
                "{TvdbId:20}",
                TemplateError::UnknownToken("{TvdbId:20}".into()),
            ),
            (
                SeriesFolder,
                "{-Release Group}",
                TemplateError::NotAllowedInField("{-Release Group}".into()),
            ),
            // Reasoning: fnd.019 now supports {TmdbId} on TV series; verify movie-only and
            // TV-only tokens still return WrongDomain in the opposite domain.
            (
                SeriesFolder,
                "{Movie Collection}",
                TemplateError::WrongDomain("{Movie Collection}".into()),
            ),
            (
                SeriesFolder,
                "{Movie Certification}",
                TemplateError::WrongDomain("{Movie Certification}".into()),
            ),
            (
                MovieFolder,
                "{tvmaze-{TvMazeId}}",
                TemplateError::WrongDomain("{TvMazeId}".into()),
            ),
        ] {
            assert_eq!(parse(field, input).unwrap_err(), expected, "{input}");
        }
    }

    #[test]
    fn tv_tmdb_tvmaze_and_movie_certification_collection_tokens_render() {
        let mut episode = episode_facts();
        episode.item.tmdb_id = Some(4242);
        episode.release = episode.release.with_tvmaze_id(Some(9876));
        let config = cfg(true, ColonPolicy::Dash);
        for (field, raw, expected) in [
            (
                TemplateField::SeriesFolder,
                "{Series Title} {tmdb-{TmdbId}} {tvmaze-{TvMazeId}}",
                "Halcyon Vale {tmdb-4242} {tvmaze-9876}",
            ),
            (
                TemplateField::StandardEpisode,
                "{Series Title} - S{season:00}E{episode:00} [tmdb-{TmdbId}][tvmaze-{TvMazeId}]",
                "Halcyon Vale - S03E07 [tmdb-4242][tvmaze-9876]",
            ),
        ] {
            let parsed = parse(field, raw).unwrap();
            assert_eq!(
                render(&parsed, RenderFacts::Episode(&episode), &config).unwrap(),
                expected
            );
        }
        // Missing IDs collapse cleanly without leaving dangling wrappers.
        episode.item.tmdb_id = None;
        episode.release = episode.release.with_tvmaze_id(None);
        let parsed = parse(
            TemplateField::SeriesFolder,
            "{Series Title} {tmdb-{TmdbId}} {tvmaze-{TvMazeId}}",
        )
        .unwrap();
        assert_eq!(
            render(&parsed, RenderFacts::Episode(&episode), &config).unwrap(),
            "Halcyon Vale"
        );

        let mut movie = movie_facts();
        for (field, raw, expected) in [
            (
                TemplateField::StandardMovie,
                "{Movie Title} ({Release Year}) [{Movie Certification}]",
                "The Wandering Harbor (2023) [PG-13]",
            ),
            (
                TemplateField::MovieFolder,
                "{Movie Collection}/{Movie Title} ({Release Year})",
                "The Harbor Collection/The Wandering Harbor (2023)",
            ),
            (
                TemplateField::MovieFolder,
                "{Movie CollectionThe}/{Movie Title} ({Release Year})",
                "Harbor Collection, The/The Wandering Harbor (2023)",
            ),
            (
                TemplateField::MovieFolder,
                "{Movie CleanCollectionThe}/{Movie Title}",
                "Harbor Collection The/The Wandering Harbor",
            ),
        ] {
            let parsed = parse(field, raw).unwrap();
            assert_eq!(
                render(&parsed, RenderFacts::Movie(&movie), &config).unwrap(),
                expected
            );
        }
        // Standalone movie omits empty collection folder level and optional certification.
        movie.catalog.collection = None;
        movie.catalog.certification = None;
        let folder = parse(
            TemplateField::MovieFolder,
            "{Movie Collection}/{Movie Title} ({Release Year})",
        )
        .unwrap();
        assert_eq!(
            render(&folder, RenderFacts::Movie(&movie), &config).unwrap(),
            "The Wandering Harbor (2023)"
        );
        let file = parse(
            TemplateField::StandardMovie,
            "{Movie Title} ({Release Year}) {[Movie Certification]}",
        )
        .unwrap();
        assert_eq!(
            render(&file, RenderFacts::Movie(&movie), &config).unwrap(),
            "The Wandering Harbor (2023)"
        );
    }

    #[test]
    fn custom_format_selector_keeps_balanced_closing_brackets() {
        let mut movie = movie_facts();
        movie.custom_formats = vec!["DV (WEB-DL)".into(), "HDR [10bit]".into()];
        for (input, expected) in [
            // The `)` closes the selector's own `(`: part of the exact name.
            ("{Custom Format:DV (WEB-DL)}", "DV (WEB-DL)"),
            ("{Custom Formats:HDR [10bit]}", "HDR [10bit]"),
            // The unmatched `]` is still the conditional suffix of the `[` prefix.
            ("{[Custom Format:DV (WEB-DL)]}", "[DV (WEB-DL)]"),
            ("title {[Custom Format:missing (x)]}", "title"),
        ] {
            let parsed = parse(TemplateField::StandardMovie, input).unwrap();
            assert_eq!(
                render(
                    &parsed,
                    RenderFacts::Movie(&movie),
                    &cfg(true, ColonPolicy::Dash)
                )
                .unwrap(),
                expected,
                "{input}"
            );
        }
    }

    #[test]
    fn custom_format_filters_normalization_and_bounded_paths() {
        let mut episode = episode_facts();
        let mut movie = movie_facts();
        let names = vec!["Zulu".into(), "A Format".into(), "ignored".into()];
        episode.custom_formats = names.clone();
        movie.custom_formats = names;
        for (field, facts) in [
            (
                TemplateField::StandardEpisode,
                RenderFacts::Episode(&episode),
            ),
            (TemplateField::StandardMovie, RenderFacts::Movie(&movie)),
        ] {
            for (input, expected) in [
                ("{Custom Formats}", "A Format Zulu ignored"),
                ("{Custom Formats:Zulu,A Format}", "A Format Zulu"),
                ("{Custom Formats:-ignored}", "A Format Zulu"),
                ("{Custom Format:A Format}", "A Format"),
                ("title {Custom Format:missing}", "title"),
                ("title {[Custom Formats:missing]}", "title"),
                ("title {-Custom Format}", "title"),
                ("{CUSTOM.FORMATS:-ignored}", "A.FORMAT.ZULU"),
                ("{custom_formats:Zulu}", "zulu"),
                ("{[Custom Formats:A Format]}", "[A Format]"),
                ("title  {Custom Formats:missing}.", "title"),
                ("title {Custom Format:a format}", "title"),
                // A space after a list comma separates names; it is not part of B's name.
                ("{Custom Formats:Zulu, A Format}", "A Format Zulu"),
                ("{Custom Formats:-ignored, Zulu}", "A Format"),
            ] {
                let parsed = parse(field, input).unwrap();
                assert_eq!(
                    render(&parsed, facts, &cfg(true, ColonPolicy::Dash)).unwrap(),
                    expected,
                    "{input}"
                );
            }
        }
        assert!(parse(TemplateField::MovieFolder, "{Custom Formats}").is_err());
        movie.custom_formats = vec!["Face/Off:secret".into()];
        let parsed = parse(TemplateField::StandardMovie, "{Custom Formats}").unwrap();
        assert_eq!(
            render(
                &parsed,
                RenderFacts::Movie(&movie),
                &cfg(true, ColonPolicy::Dash)
            )
            .unwrap(),
            "Face-Off-secret"
        );
        assert_eq!(
            render(
                &parsed,
                RenderFacts::Movie(&movie),
                &cfg(false, ColonPolicy::Dash)
            ),
            Err(RenderError::IllegalCharacter)
        );
        movie.custom_formats = vec!["???".into()];
        let wrapped = parse(TemplateField::StandardMovie, "title {[Custom Formats]}").unwrap();
        assert_eq!(
            render(
                &wrapped,
                RenderFacts::Movie(&movie),
                &cfg(true, ColonPolicy::Dash)
            )
            .unwrap(),
            "title"
        );
        movie.custom_formats = vec!["é".repeat(200)];
        assert_eq!(
            render(
                &parsed,
                RenderFacts::Movie(&movie),
                &cfg(true, ColonPolicy::Dash)
            )
            .unwrap()
            .len(),
            254
        );
    }

    #[test]
    fn translated_movie_titles_keep_numeric_limits_and_reject_invalid_selectors() {
        use TemplateField::*;
        let facts = movie_facts();
        let template = parse(MovieFolder, "{Movie Title:12} {Movie Title:pt-BR}").unwrap();
        assert_eq!(
            render(
                &template,
                RenderFacts::Movie(&facts),
                &cfg(true, ColonPolicy::Dash)
            )
            .unwrap(),
            "The Wande... The Wandering Harbor"
        );
        assert!(parse(StandardMovie, "{Movie Title:DE+FR}").is_err());
        assert!(parse(StandardMovie, "{Movie Certification:DE}").is_err());
        assert!(matches!(
            parse(SeriesFolder, "{Movie Title:DE}"),
            Err(TemplateError::WrongDomain(_))
        ));
    }

    #[test]
    fn renders_standard_episode_and_movie_tokens() {
        let facts = episode_facts();
        let t = parse(
            TemplateField::StandardEpisode,
            "{Series Title} - S{season:00}E{episode:00} - {Episode Title} [{Quality Title}]",
        )
        .unwrap();
        let out = render(
            &t,
            RenderFacts::Episode(&facts),
            &cfg(true, ColonPolicy::Dash),
        )
        .unwrap();
        assert_eq!(out, "Halcyon Vale - S03E07 - The Long Dark [WEBDL-1080p]");
        let facts = movie_facts();
        let t = parse(
            TemplateField::StandardMovie,
            "{Movie Title} ({Release Year}) {Edition Tags} [{Quality Title}]",
        )
        .unwrap();
        let out = render(
            &t,
            RenderFacts::Movie(&facts),
            &cfg(true, ColonPolicy::Dash),
        )
        .unwrap();
        assert_eq!(
            out,
            "The Wandering Harbor (2023) Director's Cut [Bluray-1080p]"
        );
    }

    #[test]
    fn folder_format_produces_multiple_components() {
        let facts = episode_facts();
        let t = parse(
            TemplateField::SeasonFolder,
            "{Series Title}/Season {season:00}",
        )
        .unwrap();
        let out = render(
            &t,
            RenderFacts::Episode(&facts),
            &cfg(true, ColonPolicy::Dash),
        )
        .unwrap();
        assert_eq!(out, "Halcyon Vale/Season 03");
    }

    #[test]
    fn unknown_token_is_rejected_and_named() {
        let err = parse(TemplateField::StandardEpisode, "{Not A Real Token}").unwrap_err();
        assert_eq!(
            err,
            TemplateError::UnknownToken("{Not A Real Token}".into())
        );
    }

    #[test]
    fn cross_domain_token_is_rejected() {
        let err = parse(TemplateField::StandardEpisode, "{Movie Title}").unwrap_err();
        assert_eq!(err, TemplateError::WrongDomain("{Movie Title}".into()));
        let err = parse(TemplateField::StandardMovie, "{Series Title}").unwrap_err();
        assert_eq!(err, TemplateError::WrongDomain("{Series Title}".into()));
    }

    #[test]
    fn field_scoping_blocks_out_of_place_tokens() {
        // A series folder is per-series; season/episode/quality tokens don't belong there.
        let err = parse(TemplateField::SeriesFolder, "{Series Title} S{season:00}").unwrap_err();
        assert_eq!(err, TemplateError::NotAllowedInField("{season:00}".into()));
        // A season folder is per-season; episode-level tokens don't belong there.
        let err = parse(TemplateField::SeasonFolder, "{Episode Title}").unwrap_err();
        assert_eq!(
            err,
            TemplateError::NotAllowedInField("{Episode Title}".into())
        );
        // A movie folder is per-movie; quality is a file-level fact.
        let err = parse(TemplateField::MovieFolder, "{Quality Title}").unwrap_err();
        assert_eq!(
            err,
            TemplateError::NotAllowedInField("{Quality Title}".into())
        );
    }

    #[test]
    fn padding_bounds_are_enforced() {
        assert!(parse(TemplateField::StandardEpisode, "{season:0}").is_ok());
        assert!(parse(TemplateField::StandardEpisode, "{season:0000}").is_ok());
        assert_eq!(
            parse(TemplateField::StandardEpisode, "{season:00000}").unwrap_err(),
            TemplateError::InvalidPadding("{season:00000}".into())
        );
        assert_eq!(
            parse(TemplateField::StandardEpisode, "{season:}").unwrap_err(),
            TemplateError::InvalidPadding("{season:}".into())
        );
        assert_eq!(
            parse(TemplateField::StandardEpisode, "{season:01}").unwrap_err(),
            TemplateError::InvalidPadding("{season:01}".into())
        );
    }

    #[test]
    fn structural_rejections() {
        assert_eq!(
            parse(TemplateField::StandardEpisode, "").unwrap_err(),
            TemplateError::Empty
        );
        assert_eq!(
            parse(
                TemplateField::StandardEpisode,
                &"a".repeat(MAX_TEMPLATE_BYTES + 1)
            )
            .unwrap_err(),
            TemplateError::TooLong
        );
        assert_eq!(
            parse(TemplateField::StandardEpisode, "{Series Title").unwrap_err(),
            TemplateError::UnbalancedBraces
        );
        assert_eq!(
            parse(TemplateField::StandardEpisode, "Series Title}").unwrap_err(),
            TemplateError::UnbalancedBraces
        );
        assert_eq!(
            parse(TemplateField::StandardEpisode, "{{Series Title}}").unwrap_err(),
            TemplateError::UnbalancedBraces
        );
        assert_eq!(
            parse(TemplateField::StandardEpisode, "{Series Title}/x").unwrap_err(),
            TemplateError::PathSeparatorInFilename
        );
        // Leading, trailing, and doubled folder separators all yield an empty component.
        for template in ["/{Series Title}", "{Series Title}/", "{Series Title}//x"] {
            assert_eq!(
                parse(TemplateField::SeriesFolder, template).unwrap_err(),
                TemplateError::EmptyPathComponent,
                "{template}"
            );
        }
        assert_eq!(
            parse(TemplateField::SeriesFolder, "..").unwrap_err(),
            TemplateError::EmptyPathComponent
        );
    }

    #[test]
    fn colon_replacement_policies() {
        let title = "Alien: Resurrection";
        let cases: &[(ColonPolicy<'_>, &str)] = &[
            (ColonPolicy::Delete, "Alien Resurrection"),
            (ColonPolicy::Dash, "Alien- Resurrection"),
            (ColonPolicy::SpaceDash, "Alien - Resurrection"),
            (ColonPolicy::SpaceDashSpace, "Alien -  Resurrection"),
            (ColonPolicy::Smart, "Alien Resurrection"),
            (ColonPolicy::Custom(" ~ "), "Alien ~  Resurrection"),
        ];
        for (policy, expected) in cases {
            assert_eq!(replace_colons(title, *policy), *expected, "{policy:?}");
        }
        // Smart inserts a dash only when no whitespace already separates the parts.
        assert_eq!(replace_colons("A:B", ColonPolicy::Smart), "A-B");
    }

    #[test]
    fn hostile_episode_title_face_off_stays_in_one_component() {
        let mut facts = episode_facts();
        facts.episode_title = Some("Face/Off".into());
        let t = parse(TemplateField::StandardEpisode, "{Episode Title}").unwrap();
        let out = render(
            &t,
            RenderFacts::Episode(&facts),
            &cfg(true, ColonPolicy::Dash),
        )
        .unwrap();
        assert_eq!(out, "Face-Off");
        assert!(!out.contains('/'));
        let err = render(
            &t,
            RenderFacts::Episode(&facts),
            &cfg(false, ColonPolicy::Dash),
        )
        .unwrap_err();
        assert_eq!(err, RenderError::IllegalCharacter);
    }

    #[test]
    fn hostile_title_of_dots_alone_is_rejected() {
        let mut facts = episode_facts();
        facts.episode_title = Some("..".into());
        let t = parse(TemplateField::StandardEpisode, "{Episode Title}").unwrap();
        let err = render(
            &t,
            RenderFacts::Episode(&facts),
            &cfg(true, ColonPolicy::Dash),
        )
        .unwrap_err();
        assert_eq!(err, RenderError::EmptyComponent);
    }

    #[test]
    fn hostile_control_characters_and_nul() {
        let mut facts = episode_facts();
        facts.episode_title = Some("Bad\u{0}Ti\ntle".into());
        let t = parse(TemplateField::StandardEpisode, "{Episode Title}").unwrap();
        let out = render(
            &t,
            RenderFacts::Episode(&facts),
            &cfg(true, ColonPolicy::Dash),
        )
        .unwrap();
        assert_eq!(out, "BadTitle");
        let err = render(
            &t,
            RenderFacts::Episode(&facts),
            &cfg(false, ColonPolicy::Dash),
        )
        .unwrap_err();
        assert_eq!(err, RenderError::IllegalCharacter);
    }

    #[test]
    fn hostile_very_long_title_is_truncated_to_byte_cap() {
        let mut facts = episode_facts();
        facts.episode_title = Some("x".repeat(500));
        let t = parse(TemplateField::StandardEpisode, "{Episode Title}").unwrap();
        let out = render(
            &t,
            RenderFacts::Episode(&facts),
            &cfg(true, ColonPolicy::Dash),
        )
        .unwrap();
        assert_eq!(out.len(), MAX_COMPONENT_BYTES);
    }

    #[test]
    fn hostile_very_long_multibyte_title_truncates_at_a_char_boundary() {
        // Each "é" is 2 bytes; 200 of them is 400 bytes, well past the 255 cap.
        // The cap must land on a char boundary, so the byte count comes out one
        // short of 255 (254) rather than panicking or splitting a code point.
        let mut facts = episode_facts();
        facts.episode_title = Some("é".repeat(200));
        let t = parse(TemplateField::StandardEpisode, "{Episode Title}").unwrap();
        let out = render(
            &t,
            RenderFacts::Episode(&facts),
            &cfg(true, ColonPolicy::Dash),
        )
        .unwrap();
        assert_eq!(out.len(), 254);
        assert_eq!(out.chars().count(), 127);
        assert!(out.chars().all(|c| c == 'é'));
    }

    #[test]
    fn literal_control_characters_in_the_template_itself_are_rejected() {
        assert_eq!(
            parse(TemplateField::StandardEpisode, "Bad\u{0}Name").unwrap_err(),
            TemplateError::IllegalLiteralCharacter
        );
        assert_eq!(
            parse(TemplateField::StandardEpisode, "Bad\nName").unwrap_err(),
            TemplateError::IllegalLiteralCharacter
        );
    }

    #[test]
    fn domain_mismatch_between_template_and_facts_is_rejected() {
        let t = parse(TemplateField::StandardEpisode, "{Series Title}").unwrap();
        let facts = movie_facts();
        let err = render(
            &t,
            RenderFacts::Movie(&facts),
            &cfg(true, ColonPolicy::Dash),
        )
        .unwrap_err();
        assert_eq!(err, RenderError::DomainMismatch);
    }

    #[test]
    fn quality_full_revision_does_not_change_quality_title() {
        let template = parse(
            TemplateField::StandardEpisode,
            "{Quality Title} - {Quality Full}",
        )
        .unwrap();
        let mut episode = episode_facts();
        episode.revision = Some(crate::media_files::FileRevision {
            version: 3,
            real: 1,
            is_repack: true,
        });
        assert_eq!(
            token_value(&Token::QualityTitle, RenderFacts::Episode(&episode)),
            "WEBDL-1080p"
        );
        assert_eq!(
            token_value(&Token::QualityFull, RenderFacts::Episode(&episode)),
            "WEBDL-1080p Proper REAL"
        );
        episode.anime = true;
        assert_eq!(
            token_value(&Token::QualityFull, RenderFacts::Episode(&episode)),
            "WEBDL-1080p v3 REAL"
        );
        let mut movie = movie_facts();
        movie.revision = episode.revision.clone();
        assert_eq!(
            token_value(&Token::QualityFull, RenderFacts::Movie(&movie)),
            "Bluray-1080p Proper REAL"
        );
        assert!(parse(TemplateField::MovieFolder, "{Quality Full}").is_err());
        assert_eq!(template.domain, MediaDomain::Tv);
    }
    #[test]
    fn shared_quality_token_works_in_both_domains() {
        let episode = episode_facts();
        let t = parse(TemplateField::StandardEpisode, "{Quality Title}").unwrap();
        assert_eq!(
            render(
                &t,
                RenderFacts::Episode(&episode),
                &cfg(true, ColonPolicy::Dash)
            )
            .unwrap(),
            "WEBDL-1080p"
        );
        let movie = movie_facts();
        let t = parse(TemplateField::StandardMovie, "{Quality Title}").unwrap();
        assert_eq!(
            render(
                &t,
                RenderFacts::Movie(&movie),
                &cfg(true, ColonPolicy::Dash)
            )
            .unwrap(),
            "Bluray-1080p"
        );
    }

    #[test]
    fn absent_optional_facts_substitute_empty_string() {
        let mut facts = episode_facts();
        facts.episode_title = None;
        let t = parse(TemplateField::StandardEpisode, "[{Episode Title}]").unwrap();
        let out = render(
            &t,
            RenderFacts::Episode(&facts),
            &cfg(true, ColonPolicy::Dash),
        )
        .unwrap();
        assert_eq!(out, "[]");
    }
}
