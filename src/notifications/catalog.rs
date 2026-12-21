//! Implementation registry: each notification implementation declares its settings schema and how
//! to turn a [`Message`] into outbound requests (or a script execution). The schema drives both
//! strict write-time validation and the UI form.
use super::{
    events::{EventKind, Message},
    model::{Field, FieldKind, ImplementationKind, ImplementationSchema, SettingValue},
    transport::Outgoing,
};
use crate::api::MediaDomain;
use std::{collections::BTreeMap, sync::OnceLock};

pub(crate) mod email;
mod library;
mod push;
mod structured;
pub(crate) mod synology;
mod trakt;
pub(crate) mod twitter;

const BOTH: &[MediaDomain] = &[MediaDomain::Tv, MediaDomain::Movies];
const MAX_TEXT_BYTES: u32 = 512;

impl Field {
    pub(super) fn new(name: &'static str, label: &'static str, kind: FieldKind) -> Self {
        Self {
            name,
            label,
            kind,
            required: false,
            secret: false,
            help: "",
            default: None,
            options: Vec::new(),
            min: None,
            max: None,
            max_length: match kind {
                FieldKind::Text | FieldKind::Url | FieldKind::Path | FieldKind::Select => {
                    Some(MAX_TEXT_BYTES)
                }
                _ => None,
            },
        }
    }
    pub(super) fn text(name: &'static str, label: &'static str) -> Self {
        Self::new(name, label, FieldKind::Text)
    }
    pub(super) fn url(name: &'static str, label: &'static str) -> Self {
        let mut f = Self::new(name, label, FieldKind::Url);
        f.max_length = Some(2048);
        f
    }
    pub(super) fn path(name: &'static str, label: &'static str) -> Self {
        let mut f = Self::new(name, label, FieldKind::Path);
        f.max_length = Some(4096);
        f
    }
    pub(super) fn secret(name: &'static str, label: &'static str) -> Self {
        let mut f = Self::new(name, label, FieldKind::Text);
        f.secret = true;
        f.max_length = Some(1024);
        f
    }
    /// A URL that embeds a credential (a chat webhook): stored as a secret, but validated against
    /// the URL and host policy when written, like any other URL setting.
    pub(super) fn secret_url(name: &'static str, label: &'static str) -> Self {
        let mut f = Self::url(name, label);
        f.secret = true;
        f
    }
    pub(super) fn number(name: &'static str, label: &'static str, min: i64, max: i64) -> Self {
        let mut f = Self::new(name, label, FieldKind::Number);
        f.min = Some(min);
        f.max = Some(max);
        f
    }
    pub(super) fn boolean(name: &'static str, label: &'static str, default: bool) -> Self {
        let mut f = Self::new(name, label, FieldKind::Boolean);
        f.default = Some(SettingValue::Bool(default));
        f
    }
    pub(super) fn select(
        name: &'static str,
        label: &'static str,
        default: &'static str,
        options: &[&'static str],
    ) -> Self {
        let mut f = Self::new(name, label, FieldKind::Select);
        f.options = options.to_vec();
        f.default = Some(SettingValue::Text(default.into()));
        f
    }
    pub(super) fn required(mut self) -> Self {
        self.required = true;
        self
    }
    pub(super) fn help(mut self, help: &'static str) -> Self {
        self.help = help;
        self
    }
    pub(super) fn default_int(mut self, value: i64) -> Self {
        self.default = Some(SettingValue::Int(value));
        self
    }
    pub(super) fn default_text(mut self, value: &str) -> Self {
        self.default = Some(SettingValue::Text(value.into()));
        self
    }
}

/// Merged view of validated settings and decrypted secrets handed to builders.
pub struct Config<'a> {
    pub settings: &'a BTreeMap<String, SettingValue>,
    pub secrets: &'a BTreeMap<String, String>,
}
impl Config<'_> {
    /// Empty string when unset.
    pub fn text(&self, name: &str) -> &str {
        match self.settings.get(name) {
            Some(SettingValue::Text(v)) => v,
            _ => self.secrets.get(name).map_or("", String::as_str),
        }
    }
    pub fn opt(&self, name: &str) -> Option<&str> {
        Some(self.text(name)).filter(|v| !v.is_empty())
    }
    pub fn int(&self, name: &str) -> Option<i64> {
        match self.settings.get(name) {
            Some(SettingValue::Int(v)) => Some(*v),
            _ => None,
        }
    }
    pub fn bool(&self, name: &str) -> bool {
        matches!(self.settings.get(name), Some(SettingValue::Bool(true)))
    }
    /// Comma separated list, trimmed, empties dropped.
    pub fn list(&self, name: &str) -> Vec<String> {
        self.text(name)
            .split(',')
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
            .collect()
    }
}

pub use library::plex_requests as plex;

pub type HttpAck = fn(&Config, &Message, &Outgoing, &serde_json::Value) -> bool;
pub type HttpBuild = fn(&Config, &Message) -> Result<Vec<Outgoing>, &'static str>;

#[derive(Clone, Copy)]
pub enum Build {
    /// Pure request construction; the dispatcher performs the I/O.
    Http(HttpBuild),
    /// An HTTP success alone does not establish provider acceptance.
    CheckedHttp(HttpBuild, HttpAck),
    /// Executes a local program (no shell) with the event environment.
    Script,
    Email,
    /// Fixed local executable with event-derived argument boundaries.
    Synology,
    /// Plex needs a section lookup before it can refresh, so it has its own flow.
    Plex,
}

pub struct Implementation {
    pub name: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub kind: ImplementationKind,
    pub domains: &'static [MediaDomain],
    pub fields: fn() -> Vec<Field>,
    pub build: Build,
}

fn registry() -> &'static [Implementation] {
    static REGISTRY: OnceLock<Vec<Implementation>> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        let mut all = Vec::new();
        all.extend(structured::implementations());
        all.extend(push::implementations());
        all.extend(library::implementations());
        all.push(synology::implementation());
        all.push(email::implementation());
        all.push(trakt::implementation());
        all.push(twitter::implementation());
        all.sort_by_key(|i| i.name);
        all
    })
}
pub fn find(name: &str) -> Option<&'static Implementation> {
    registry().iter().find(|i| i.name == name)
}
pub fn schemas() -> Vec<ImplementationSchema> {
    registry()
        .iter()
        .map(|i| ImplementationSchema {
            implementation: i.name,
            label: i.label,
            description: i.description,
            kind: i.kind,
            domains: i.domains.to_vec(),
            tv_events: if i.domains.contains(&MediaDomain::Tv) {
                events(i.name, MediaDomain::Tv)
            } else {
                Vec::new()
            },
            movie_events: if i.domains.contains(&MediaDomain::Movies) {
                events(i.name, MediaDomain::Movies)
            } else {
                Vec::new()
            },
            fields: (i.fields)(),
        })
        .collect()
}

/// Every event a TV and a movie destination can carry, in the parity matrix's letters: G grab,
/// D import (an upgrade is an import), C TV import complete, R rename, A owner added, F file
/// deleted, X owner deleted, H health issue, B health restored, U application update, M manual
/// intervention.
const FULL_TV: &str = "GDCRAFXHBUM";
const FULL_MOVIES: &str = "GDRAFXHBUM";
/// Message destinations have no rename message.
const MESSAGE_TV: &str = "GDCAFXHBUM";
const MESSAGE_MOVIES: &str = "GDAFXHBUM";

/// The events each implementation actually delivers, per domain. A trigger outside this table is
/// refused when saved and ignored when delivered, so a destination never claims an event its
/// handler drops. Entries list what the handler does today, not what it may support later.
const EVENTS: &[(&str, &str, &str)] = &[
    ("apprise", MESSAGE_TV, MESSAGE_MOVIES),
    ("custom_script", FULL_TV, FULL_MOVIES),
    ("discord", FULL_TV, FULL_MOVIES),
    ("email", MESSAGE_TV, MESSAGE_MOVIES),
    ("gotify", MESSAGE_TV, MESSAGE_MOVIES),
    ("join", MESSAGE_TV, MESSAGE_MOVIES),
    // Kodi has no movie-add handler.
    ("kodi", FULL_TV, "GDRFXHBUM"),
    ("mailgun", MESSAGE_TV, MESSAGE_MOVIES),
    // Emby and Jellyfin have no manual-intervention message and no movie-add handler.
    ("media_browser", "GDCRAFXHBU", "GDRFXHBU"),
    ("notifiarr", FULL_TV, FULL_MOVIES),
    ("ntfy", MESSAGE_TV, MESSAGE_MOVIES),
    ("plex", "DCRAFX", "DRFX"),
    ("prowl", MESSAGE_TV, MESSAGE_MOVIES),
    ("pushbullet", MESSAGE_TV, MESSAGE_MOVIES),
    ("pushcut", MESSAGE_TV, MESSAGE_MOVIES),
    ("pushover", MESSAGE_TV, MESSAGE_MOVIES),
    ("pushsafer", "", MESSAGE_MOVIES),
    ("sendgrid", MESSAGE_TV, MESSAGE_MOVIES),
    ("signal", MESSAGE_TV, MESSAGE_MOVIES),
    ("simplepush", MESSAGE_TV, MESSAGE_MOVIES),
    // Slack has no movie-add handler.
    ("slack", FULL_TV, "GDRFXHBUM"),
    // An owner deletion may keep its media, so no folder removal is sent for it yet.
    ("synology_indexer", "DCRAF", "DRF"),
    ("telegram", MESSAGE_TV, MESSAGE_MOVIES),
    // Collection writes cover imports only; removals and additions are not synchronised yet.
    ("trakt", "DC", "D"),
    ("twitter", MESSAGE_TV, MESSAGE_MOVIES),
    ("webhook", FULL_TV, FULL_MOVIES),
];

fn code(kind: EventKind) -> Option<char> {
    Some(match kind {
        EventKind::Grab => 'G',
        EventKind::Import => 'D',
        EventKind::ImportComplete => 'C',
        EventKind::Rename => 'R',
        EventKind::Add => 'A',
        EventKind::FileDelete => 'F',
        EventKind::Delete => 'X',
        EventKind::HealthIssue => 'H',
        EventKind::HealthRestored => 'B',
        EventKind::ApplicationUpdate => 'U',
        EventKind::ManualInteraction => 'M',
        EventKind::Test => return None,
    })
}

/// Every deliverable kind, in matrix order.
pub const KINDS: [EventKind; 11] = [
    EventKind::Grab,
    EventKind::Import,
    EventKind::ImportComplete,
    EventKind::Rename,
    EventKind::Add,
    EventKind::FileDelete,
    EventKind::Delete,
    EventKind::HealthIssue,
    EventKind::HealthRestored,
    EventKind::ApplicationUpdate,
    EventKind::ManualInteraction,
];

fn codes(implementation: &str, domain: MediaDomain) -> &'static str {
    EVENTS
        .iter()
        .find(|(name, _, _)| *name == implementation)
        .map_or("", |(_, tv, movies)| match domain {
            MediaDomain::Tv => tv,
            MediaDomain::Movies => movies,
        })
}

/// Whether `implementation` delivers `kind` in `domain`. A test is always deliverable where the
/// domain is; an unknown implementation delivers nothing.
pub fn supports(implementation: &str, domain: MediaDomain, kind: EventKind) -> bool {
    match code(kind) {
        Some(letter) => codes(implementation, domain).contains(letter),
        None => true,
    }
}

/// The kinds `implementation` delivers in `domain`, in matrix order.
pub fn events(implementation: &str, domain: MediaDomain) -> Vec<EventKind> {
    KINDS
        .into_iter()
        .filter(|kind| supports(implementation, domain, *kind))
        .collect()
}

/// The trigger flags that select each kind; modifiers travel with the trigger they refine.
pub fn flag_kinds(flags: &super::model::Flags) -> [(bool, EventKind); 14] {
    [
        (flags.on_grab, EventKind::Grab),
        (flags.on_import, EventKind::Import),
        (flags.on_upgrade, EventKind::Import),
        (flags.on_import_complete, EventKind::ImportComplete),
        (flags.on_rename, EventKind::Rename),
        (flags.on_add, EventKind::Add),
        (flags.on_delete, EventKind::Delete),
        (flags.on_file_delete, EventKind::FileDelete),
        (flags.on_file_delete_for_upgrade, EventKind::FileDelete),
        (flags.on_health_issue, EventKind::HealthIssue),
        (flags.on_health_restored, EventKind::HealthRestored),
        (flags.include_health_warnings, EventKind::HealthIssue),
        (flags.on_application_update, EventKind::ApplicationUpdate),
        (flags.on_manual_interaction, EventKind::ManualInteraction),
    ]
}

/// Clears every trigger `implementation` cannot deliver in `domain`. Rows saved before the
/// table existed may hold such triggers; they are reported, and delivered, as off.
pub fn mask(
    implementation: &str,
    domain: MediaDomain,
    flags: super::model::Flags,
) -> super::model::Flags {
    let ok = |kind| supports(implementation, domain, kind);
    let health = ok(EventKind::HealthIssue);
    super::model::Flags {
        on_grab: flags.on_grab && ok(EventKind::Grab),
        on_import: flags.on_import && ok(EventKind::Import),
        on_upgrade: flags.on_upgrade && ok(EventKind::Import),
        on_import_complete: flags.on_import_complete && ok(EventKind::ImportComplete),
        on_rename: flags.on_rename && ok(EventKind::Rename),
        on_add: flags.on_add && ok(EventKind::Add),
        on_delete: flags.on_delete && ok(EventKind::Delete),
        on_file_delete: flags.on_file_delete && ok(EventKind::FileDelete),
        on_file_delete_for_upgrade: flags.on_file_delete_for_upgrade && ok(EventKind::FileDelete),
        on_health_issue: flags.on_health_issue && health,
        on_health_restored: flags.on_health_restored && ok(EventKind::HealthRestored),
        include_health_warnings: flags.include_health_warnings && health,
        on_application_update: flags.on_application_update && ok(EventKind::ApplicationUpdate),
        on_manual_interaction: flags.on_manual_interaction && ok(EventKind::ManualInteraction),
    }
}

/// Library updaters react only to events that change files on disk.
pub fn changes_library(kind: EventKind) -> bool {
    matches!(
        kind,
        EventKind::Import
            | EventKind::ImportComplete
            | EventKind::Rename
            | EventKind::Delete
            | EventKind::FileDelete
            | EventKind::Add
    )
}

/// Truncates at a character boundary to at most `max` bytes.
pub fn clip(value: &str, max: usize) -> String {
    if value.len() <= max {
        return value.to_owned();
    }
    let mut end = max;
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    value[..end].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notifications::model::Flags;
    use std::collections::BTreeSet;

    /// The event codes #125 requires per destination, copied from the parity matrix.
    const REQUIRED: &[(&str, &str, &str)] = &[
        ("apprise", "GDCAFXHBUM", "GDAFXHBUM"),
        ("custom_script", "GDCRAFXHBUM", "GDRAFXHBUM"),
        ("discord", "GDCRAFXHBUM", "GDRAFXHBUM"),
        ("email", "GDCAFXHBUM", "GDAFXHBUM"),
        ("gotify", "GDCAFXHBUM", "GDAFXHBUM"),
        ("join", "GDCAFXHBUM", "GDAFXHBUM"),
        ("kodi", "GDCRAFXHBUM", "GDRFXHBUM"),
        ("mailgun", "GDCAFXHBUM", "GDAFXHBUM"),
        ("media_browser", "GDCRAFXHBU", "GDRFXHBU"),
        ("notifiarr", "GDCRAFXHBUM", "GDRAFXHBUM"),
        ("ntfy", "GDCAFXHBUM", "GDAFXHBUM"),
        ("plex", "DCRAFX", "DRFX"),
        ("prowl", "GDCAFXHBUM", "GDAFXHBUM"),
        ("pushbullet", "GDCAFXHBUM", "GDAFXHBUM"),
        ("pushcut", "GDCAFXHBUM", "GDAFXHBUM"),
        ("pushover", "GDCAFXHBUM", "GDAFXHBUM"),
        ("pushsafer", "", "GDAFXHBUM"),
        ("sendgrid", "GDCAFXHBUM", "GDAFXHBUM"),
        ("signal", "GDCAFXHBUM", "GDAFXHBUM"),
        ("simplepush", "GDCAFXHBUM", "GDAFXHBUM"),
        ("slack", "GDCRAFXHBUM", "GDRFXHBUM"),
        ("synology_indexer", "DCRAFX", "DRFX"),
        ("telegram", "GDCAFXHBUM", "GDAFXHBUM"),
        ("trakt", "DCAFX", "DFX"),
        ("twitter", "GDCAFXHBUM", "GDAFXHBUM"),
        ("webhook", "GDCRAFXHBUM", "GDRAFXHBUM"),
    ];
    /// Required events whose handlers do not exist yet. Each removal from this list must come
    /// with the handler and a delivery test.
    const PENDING: &[(&str, &str, &str)] =
        &[("synology_indexer", "X", "X"), ("trakt", "AFX", "FX")];

    #[test]
    fn the_event_table_covers_exactly_the_registered_implementations() {
        let registered: BTreeSet<&str> = registry().iter().map(|i| i.name).collect();
        let tabled: BTreeSet<&str> = EVENTS.iter().map(|(name, _, _)| *name).collect();
        assert_eq!(registered, tabled);
        assert_eq!(EVENTS.len(), tabled.len(), "duplicate table entries");
        for i in registry() {
            for domain in [MediaDomain::Tv, MediaDomain::Movies] {
                let letters = codes(i.name, domain);
                assert!(
                    letters.chars().all(|c| "GDCRAFXHBUM".contains(c)),
                    "{} {domain:?}",
                    i.name
                );
                assert_eq!(
                    letters.is_empty(),
                    !i.domains.contains(&domain),
                    "{} {domain:?}: events listed for a domain it lacks, or none for one it has",
                    i.name
                );
            }
            assert!(!codes(i.name, MediaDomain::Movies).contains('C'));
        }
    }

    #[test]
    fn the_event_table_is_the_required_matrix_less_the_named_pending_handlers() {
        let without = |all: &str, missing: &str| -> String {
            all.chars().filter(|c| !missing.contains(*c)).collect()
        };
        for (name, tv, movies) in REQUIRED {
            let (pending_tv, pending_movies) = PENDING
                .iter()
                .find(|(n, _, _)| n == name)
                .map_or(("", ""), |(_, t, m)| (*t, *m));
            assert_eq!(
                codes(name, MediaDomain::Tv),
                without(tv, pending_tv),
                "{name} tv"
            );
            assert_eq!(
                codes(name, MediaDomain::Movies),
                without(movies, pending_movies),
                "{name} movies"
            );
        }
        assert_eq!(REQUIRED.len(), EVENTS.len());
    }

    #[test]
    fn masking_clears_only_the_triggers_an_implementation_drops() {
        let every = Flags {
            on_grab: true,
            on_import: true,
            on_upgrade: true,
            on_import_complete: true,
            on_rename: true,
            on_add: true,
            on_delete: true,
            on_file_delete: true,
            on_file_delete_for_upgrade: true,
            on_health_issue: true,
            on_health_restored: true,
            include_health_warnings: true,
            on_application_update: true,
            on_manual_interaction: true,
        };
        assert_eq!(mask("webhook", MediaDomain::Tv, every), every);
        let plex = mask("plex", MediaDomain::Movies, every);
        assert!(plex.on_import && plex.on_upgrade && plex.on_rename && plex.on_delete);
        assert!(plex.on_file_delete && plex.on_file_delete_for_upgrade);
        assert!(!plex.on_grab && !plex.on_add && !plex.on_import_complete);
        assert!(!plex.on_health_issue && !plex.include_health_warnings);
        assert!(!plex.on_health_restored && !plex.on_application_update);
        assert!(!plex.on_manual_interaction);
        let gotify = mask("gotify", MediaDomain::Tv, every);
        assert_eq!(
            gotify,
            Flags {
                on_rename: false,
                ..every
            }
        );
        assert_eq!(mask("no_such", MediaDomain::Tv, every), Flags::default());
        assert!(supports("plex", MediaDomain::Tv, EventKind::Test));
    }
}
