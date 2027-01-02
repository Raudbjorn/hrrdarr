//! Allowlisted `tracing::Subscriber` that captures only `hrrdarr` subsystem
//! events, redacts every field at the source, and forwards them to `LogStore`.
use super::{LogLevel, LogStore, NewLogEntry, redact};
use std::{
    fmt::{self, Write as _},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use tracing::{
    Event, Id, Metadata, Subscriber,
    field::{Field, Visit},
    span::{Attributes, Record},
};

pub struct LogSubscriber {
    store: Arc<LogStore>,
    stderr: bool,
    next_span: AtomicU64,
}

impl LogSubscriber {
    pub fn new(store: Arc<LogStore>, stderr: bool) -> Self {
        Self {
            store,
            stderr,
            next_span: AtomicU64::new(1),
        }
    }
}

fn target_allowed(target: &str) -> bool {
    target == "hrrdarr" || target.starts_with("hrrdarr::")
}

impl Subscriber for LogSubscriber {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        let active = self.store.level();
        active != LogLevel::Off
            && target_allowed(metadata.target())
            && LogLevel::from_tracing(*metadata.level()) <= active
    }

    fn new_span(&self, _span: &Attributes<'_>) -> Id {
        Id::from_u64(self.next_span.fetch_add(1, Ordering::Relaxed))
    }

    fn record(&self, _span: &Id, _values: &Record<'_>) {}

    fn record_follows_from(&self, _span: &Id, _follows: &Id) {}

    fn event(&self, event: &Event<'_>) {
        let meta = event.metadata();
        if !self.enabled(meta) {
            return;
        }
        let mut visitor = RedactingVisitor::default();
        event.record(&mut visitor);
        let level = LogLevel::from_tracing(*meta.level());
        let component = visitor
            .component
            .unwrap_or_else(|| meta.target().to_owned());
        let scope = match visitor.scope.as_deref() {
            Some("tv") => "tv",
            Some("movies") => "movies",
            _ => "system",
        };
        let mut message = visitor.message.unwrap_or_default();
        if !visitor.extras.is_empty() {
            if !message.is_empty() {
                message.push(' ');
            }
            for (idx, (key, value)) in visitor.extras.iter().enumerate() {
                if idx > 0 {
                    message.push(' ');
                }
                let _ = write!(message, "{key}={value}");
            }
        }
        if message.is_empty() {
            message = meta.name().to_owned();
        }
        let entry = NewLogEntry {
            scope: scope.to_owned(),
            level,
            component,
            method: visitor.method,
            message,
            exception: visitor.exception,
            exception_type: visitor.exception_type,
            command_id: visitor.command_id,
            library_id: visitor.library_id,
            subject: visitor.subject,
        };
        let formatted = self.store.record(entry);
        if self.stderr {
            eprintln!("{formatted}");
        }
    }

    fn enter(&self, _span: &Id) {}

    fn exit(&self, _span: &Id) {}
}

#[derive(Default)]
struct RedactingVisitor {
    message: Option<String>,
    scope: Option<String>,
    component: Option<String>,
    method: Option<String>,
    exception: Option<String>,
    exception_type: Option<String>,
    command_id: Option<String>,
    library_id: Option<i64>,
    subject: Option<String>,
    extras: Vec<(String, String)>,
}

impl RedactingVisitor {
    fn push_value(&mut self, name: &str, raw: String) {
        let value = redact::redact_field(name, &raw);
        match name {
            "message" => self.message = Some(value),
            "scope" | "media_type" | "domain" => {
                if value == "tv" || value == "movies" || value == "system" {
                    self.scope = Some(value);
                } else {
                    self.extras.push((name.to_owned(), value));
                }
            }
            "component" | "logger" => {
                if !value.is_empty() {
                    self.component = Some(value);
                }
            }
            "method" | "operation" => {
                if !value.is_empty() {
                    self.method = Some(value);
                }
            }
            "exception" => {
                if !value.is_empty() {
                    self.exception = Some(value);
                }
            }
            "exception_type" | "error_code" | "error_class" => {
                if !value.is_empty() {
                    self.exception_type = Some(value.clone());
                }
                if name != "exception_type" {
                    self.extras.push((name.to_owned(), value));
                }
            }
            "command_id" => {
                if uuid::Uuid::parse_str(&value).is_ok() {
                    self.command_id = Some(value.clone());
                }
                self.extras.push((name.to_owned(), value));
            }
            "subject" => {
                if !value.is_empty() {
                    self.subject = Some(value);
                }
            }
            _ => self.extras.push((name.to_owned(), value)),
        }
    }
}

impl Visit for RedactingVisitor {
    fn record_i64(&mut self, field: &Field, value: i64) {
        if field.name() == "library_id" {
            self.library_id = Some(value);
        } else {
            self.push_value(field.name(), value.to_string());
        }
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.push_value(field.name(), value.to_string());
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.push_value(field.name(), value.to_string());
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        self.push_value(field.name(), value.to_owned());
    }

    fn record_error(&mut self, field: &Field, value: &(dyn std::error::Error + 'static)) {
        // Never walk arbitrary source chains; only redact top-level display text.
        self.push_value(field.name(), value.to_string());
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        self.push_value(field.name(), format!("{value:?}"));
    }
}
