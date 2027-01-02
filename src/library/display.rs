//! Display settings live in the revisioned library document, one per media domain.
use super::*;
use crate::calendar::MovieReleaseType;
pub(crate) use crate::localization::InterfaceLanguage;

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
    pub(super) language: InterfaceLanguage,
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
    pub(super) fn default_for(domain: Domain, language: InterfaceLanguage) -> Self {
        let tv = domain == Domain::Tv;
        Self {
            language,
            movie_info_language: None,
            movie_runtime_format: None,
            locale: language.default_locale().into(),
            time_zone: "local".into(),
            date_style: DateStyle::Full,
            first_day_of_week: None,
            week_column_header: None,
            show_relative_dates: None,
            time_style: TimeStyle::TwentyFour,
            theme: Theme::Light,
            columns: vec![
                LibrarySort::Year,
                LibrarySort::Profile,
                LibrarySort::Size,
                LibrarySort::Files,
                LibrarySort::Monitoring,
            ],
            unmonitored: false,
            specials: tv.then_some(true),
            premieres_only: tv.then_some(false),
            all_day: tv.then_some(false),
            release_types: (!tv).then(|| {
                vec![
                    MovieReleaseType::InCinemas,
                    MovieReleaseType::Digital,
                    MovieReleaseType::Physical,
                ]
            }),
        }
    }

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
    Ok(language.unwrap_or(InterfaceLanguage::En).code().into())
}

pub(crate) async fn ui_interface_language(
    c: &Connection,
    domain: Domain,
) -> Result<InterfaceLanguage> {
    let settings = read_ui_settings(c).await?;
    let view = match domain {
        Domain::Tv => settings.library.tv,
        Domain::Movies => settings.library.movies,
    };
    Ok(settings
        .library
        .language
        .or_else(|| view.display.map(|d| d.language))
        .unwrap_or(InterfaceLanguage::En))
}

pub(crate) async fn set_ui_language(
    c: &Connection,
    domain: Domain,
    language: InterfaceLanguage,
) -> Result<()> {
    let mut current = read_ui_settings(c).await?;
    // A scoped V3 change preserves the other domain's effective language.
    if let Some(global) = current.library.language.take() {
        for (scope, other) in [
            (Domain::Tv, &mut current.library.tv),
            (Domain::Movies, &mut current.library.movies),
        ] {
            other
                .display
                .get_or_insert_with(|| LibraryDisplay::default_for(scope, global))
                .language = global;
        }
    }
    let view = match domain {
        Domain::Tv => &mut current.library.tv,
        Domain::Movies => &mut current.library.movies,
    };
    match &mut view.display {
        Some(display) => display.language = language,
        None => view.display = Some(LibraryDisplay::default_for(domain, language)),
    }
    current.library.validate()?;
    let json =
        serde_json::to_string(&current.library).map_err(|_| bad("Invalid library preferences"))?;
    c.execute(
        "INSERT INTO library_preferences(id,revision,settings) VALUES(1,1,?)
         ON CONFLICT(id) DO UPDATE SET revision=revision+1,settings=excluded.settings",
        [json],
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn set_ui_language_and_movie_info_language_follow_all_interface_languages() {
        let dir = std::env::temp_dir().join(format!("display-lang-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = Database::open_local(dir.join("test.db")).await.unwrap();
        let c = db.connect().await.unwrap();
        assert_eq!(movie_info_language(&c).await.unwrap(), "en");
        set_ui_language(&c, Domain::Movies, InterfaceLanguage::PtBr)
            .await
            .unwrap();
        assert_eq!(
            ui_interface_language(&c, Domain::Movies).await.unwrap(),
            InterfaceLanguage::PtBr
        );
        assert_eq!(
            ui_interface_language(&c, Domain::Tv).await.unwrap(),
            InterfaceLanguage::En
        );
        assert_eq!(movie_info_language(&c).await.unwrap(), "pt-br");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
