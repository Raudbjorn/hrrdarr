//! Display settings live in the revisioned library document, one per media domain.
use super::*;
use crate::calendar::MovieReleaseType;

#[derive(Clone, Copy, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub(super) enum InterfaceLanguage {
    En,
    Is,
}

#[derive(Clone, Copy, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub(super) enum HeaderColor {
    Default,
    Blue,
    Slate,
    Purple,
    Green,
    Amber,
    Red,
}

#[derive(Clone, Copy, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub(super) enum MovieRuntimeFormat {
    HoursMinutes,
    Minutes,
}

#[derive(Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
enum DateStyle {
    Short,
    Medium,
    Long,
    Full,
}

#[derive(Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
enum WeekColumnHeader {
    Short,
    Long,
    ShortDate,
    Date,
}

#[derive(Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
enum TimeStyle {
    Locale,
    Twelve,
    TwentyFour,
}

#[derive(Clone, Copy, Serialize, Deserialize, ts_rs::TS)]
#[serde(rename_all = "snake_case")]
pub(super) enum Theme {
    Light,
    Dark,
    System,
}

#[derive(Serialize, Deserialize, ts_rs::TS)]
#[serde(deny_unknown_fields)]
pub(super) struct LibraryDisplay {
    language: InterfaceLanguage,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    movie_info_language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    movie_runtime_format: Option<MovieRuntimeFormat>,
    locale: String,
    time_zone: String,
    date_style: DateStyle,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    first_day_of_week: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    week_column_header: Option<WeekColumnHeader>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    show_relative_dates: Option<bool>,
    time_style: TimeStyle,
    theme: Theme,
    columns: Vec<LibrarySort>,
    unmonitored: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    specials: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    premieres_only: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    all_day: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    release_types: Option<Vec<MovieReleaseType>>,
}

impl LibraryDisplay {
    pub(super) fn validate(&self, domain: Domain) -> Result<()> {
        // The browser resolves the zone with its own Intl database. Never interpret it as a path.
        let zone = self.time_zone.as_str();
        let locale = self.locale.as_bytes();
        if !(locale.len() == 5
            && locale[2] == b'-'
            && locale[..2].iter().all(u8::is_ascii_lowercase)
            && locale[3..].iter().all(u8::is_ascii_uppercase))
            || !(matches!(zone, "local" | "UTC")
                || (zone.len() <= 64
                    && (2..=3).contains(&zone.split('/').count())
                    && zone.split('/').all(|part| {
                        !part.is_empty()
                            && part.as_bytes()[0].is_ascii_alphabetic()
                            && part.bytes().all(|ch| {
                                ch.is_ascii_alphanumeric() || matches!(ch, b'_' | b'-' | b'+')
                            })
                    })))
        {
            return Err(bad("Invalid display locale or time zone"));
        }
        for column in &self.columns {
            column.validate(domain)?;
        }
        if self.columns.contains(&LibrarySort::Title)
            || self.columns.iter().collect::<BTreeSet<_>>().len() != self.columns.len()
        {
            return Err(bad("Choose each library column once"));
        }
        if self.movie_runtime_format.is_some() && domain != Domain::Movies {
            return Err(bad("Movie runtime format applies to movies only"));
        }
        if let Some(code) = &self.movie_info_language
            && (domain != Domain::Movies
                || crate::metadata::description::language(code).as_ref() != Some(code))
        {
            return Err(bad("Invalid movie information language"));
        }
        if self.first_day_of_week.is_some_and(|day| day > 6)
            || (domain == Domain::Tv && self.release_types.is_some())
            || (domain == Domain::Movies
                && (self.specials.is_some()
                    || self.premieres_only.is_some()
                    || self.all_day.is_some()))
            || self.release_types.as_ref().is_some_and(|types| {
                types.len() > 3 || types.iter().collect::<BTreeSet<_>>().len() != types.len()
            })
        {
            return Err(bad("Invalid Calendar options for this library"));
        }
        Ok(())
    }
}

pub(crate) async fn movie_info_language(c: &Connection) -> Result<String> {
    let settings = read_ui_settings(c).await?;
    let display = settings.library.movies.display;
    if let Some(LibraryDisplay {
        movie_info_language: Some(code),
        ..
    }) = display
    {
        return Ok(code);
    }
    let language = settings
        .library
        .language
        .or_else(|| display.map(|d| d.language));
    Ok(match language {
        Some(InterfaceLanguage::Is) => "is".into(),
        _ => "en".into(),
    })
}

pub(crate) async fn ui_language(c: &Connection, domain: Domain) -> Result<&'static str> {
    let settings = read_ui_settings(c).await?;
    let view = match domain {
        Domain::Tv => settings.library.tv,
        Domain::Movies => settings.library.movies,
    };
    let language = settings
        .library
        .language
        .or_else(|| view.display.map(|d| d.language));
    Ok(match language {
        Some(InterfaceLanguage::Is) => "is",
        _ => "en",
    })
}
