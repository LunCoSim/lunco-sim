//! The WARN and ERROR events this process has logged, kept for a reader.
//!
//! [`RecordLayer`] is the logger's record beside the console: a process has
//! one tracing subscriber, so the record covers every World and thread of it,
//! headless and windowed. The product log filter decides first; what it
//! silences is neither printed nor recorded. The console collapses repeats
//! ([`crate::log_dedup`]), the record keeps each occurrence.
//!
//! An INFO, DEBUG or TRACE event costs one level comparison. A WARN or ERROR
//! event is formatted before the record is locked and nothing logs while it is
//! locked, so a message whose formatting logs, and a reader that logs, are safe.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::sync::{Mutex, MutexGuard, PoisonError};

use bevy::log::tracing::field::{Field, Visit};
use bevy::log::tracing::{Event, Level, Subscriber};
use bevy::log::tracing_subscriber::{Layer, layer::Context};

use crate::log_dedup::SUMMARY_TARGET;

/// Entries kept. Older ones are dropped and counted by [`LoggedSince::dropped`].
const MAX_ENTRIES: usize = 512;
/// Longest kept message, in characters.
const MAX_MESSAGE_CHARS: usize = 1000;

/// How serious a recorded event is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoggedLevel {
    Warning,
    Error,
}

impl LoggedLevel {
    /// The name the diagnostics queries use for this severity.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Warning => "warning",
            Self::Error => "error",
        }
    }
}

/// One recorded WARN or ERROR event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoggedEvent {
    /// Position in the process's sequence of recorded events, from 1.
    pub sequence: u64,
    pub level: LoggedLevel,
    /// Log target, normally the module that logged.
    pub target: String,
    /// The message, then the event's other fields as `name=value`.
    pub message: String,
}

/// What was recorded after a cursor.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LoggedSince {
    /// Sequence of the newest recorded event; the cursor for the next read.
    pub cursor: u64,
    /// Events after the requested cursor that are no longer kept.
    pub dropped: u64,
    /// Kept events after the requested cursor, oldest first.
    pub events: Vec<LoggedEvent>,
}

struct Record {
    newest: u64,
    events: VecDeque<LoggedEvent>,
}

impl Record {
    const fn new() -> Self {
        Self {
            newest: 0,
            events: VecDeque::new(),
        }
    }

    fn push(&mut self, level: LoggedLevel, target: String, message: String) {
        self.newest += 1;
        if self.events.len() == MAX_ENTRIES {
            self.events.pop_front();
        }
        self.events.push_back(LoggedEvent {
            sequence: self.newest,
            level,
            target,
            message,
        });
    }

    fn since(&self, cursor: u64) -> LoggedSince {
        let events: Vec<LoggedEvent> = self
            .events
            .iter()
            .filter(|event| event.sequence > cursor)
            .cloned()
            .collect();
        LoggedSince {
            cursor: self.newest,
            dropped: self.newest.saturating_sub(cursor) - events.len() as u64,
            events,
        }
    }
}

/// Process-wide, because the tracing subscriber is.
static RECORD: Mutex<Record> = Mutex::new(Record::new());

fn record() -> MutexGuard<'static, Record> {
    RECORD.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The events recorded after `cursor`; `0` reads from process start.
pub fn logged_since(cursor: u64) -> LoggedSince {
    record().since(cursor)
}

/// The recording layer, for the `custom_layer` of the host's `LogPlugin`.
pub struct RecordLayer;

impl<S: Subscriber> Layer<S> for RecordLayer {
    fn on_event(&self, event: &Event<'_>, _ctx: Context<'_, S>) {
        let metadata = event.metadata();
        let level = match *metadata.level() {
            Level::ERROR => LoggedLevel::Error,
            Level::WARN => LoggedLevel::Warning,
            _ => return,
        };
        // The console's repeat counts describe events already recorded.
        if metadata.target() == SUMMARY_TARGET {
            return;
        }
        let mut text = EventText::default();
        event.record(&mut text);
        let target = text
            .log_target
            .take()
            .unwrap_or_else(|| metadata.target().to_owned());
        let message = text.into_message();
        record().push(level, target, message);
    }
}

/// An event's fields as text.
#[derive(Default)]
struct EventText {
    message: String,
    fields: String,
    /// The target of an event that came through the `log` crate, whose tracing
    /// metadata names only the bridge.
    log_target: Option<String>,
}

impl EventText {
    fn push(&mut self, field: &Field, value: std::fmt::Arguments<'_>) {
        // Writing to a `String` cannot fail.
        let _ = match field.name() {
            "message" => write!(self.message, "{value}"),
            name if name.starts_with("log.") => Ok(()),
            name => write!(self.fields, " {name}={value}"),
        };
    }

    fn into_message(self) -> String {
        let text = format!("{}{}", self.message, self.fields);
        let text = text.trim();
        match text.char_indices().nth(MAX_MESSAGE_CHARS) {
            Some((end, _)) => format!("{}…", &text[..end]),
            None => text.to_owned(),
        }
    }
}

impl Visit for EventText {
    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "log.target" {
            self.log_target = Some(value.to_owned());
            return;
        }
        self.push(field, format_args!("{value}"));
    }

    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.push(field, format_args!("{value:?}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::log::tracing;
    use bevy::log::tracing_subscriber::{Registry, layer::SubscriberExt};

    #[test]
    fn a_full_record_reports_what_it_dropped() {
        let mut record = Record::new();
        for index in 0..MAX_ENTRIES + 3 {
            record.push(LoggedLevel::Warning, "t".into(), index.to_string());
        }
        let all = record.since(0);
        assert_eq!(all.events.len(), MAX_ENTRIES);
        assert_eq!(all.dropped, 3);
        assert_eq!(all.cursor, (MAX_ENTRIES + 3) as u64);

        let last = record.since(all.cursor - 1);
        assert_eq!((last.events.len(), last.dropped), (1, 0));
        assert_eq!(record.since(all.cursor).events, Vec::new());
        // A cursor from another process is ahead of this record.
        assert_eq!(record.since(all.cursor + 10).dropped, 0);
    }

    /// A value whose formatting logs must neither deadlock nor lose an event.
    struct LogsWhileFormatted;
    impl std::fmt::Display for LogsWhileFormatted {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            let _ = logged_since(0);
            f.write_str("formatted")
        }
    }

    #[test]
    fn only_warnings_and_errors_are_recorded() {
        let start = logged_since(0).cursor;
        tracing::subscriber::with_default(Registry::default().with(RecordLayer), || {
            tracing::info!(target: "log_record_test", "quiet");
            tracing::warn!(target: "log_record_test", count = 2, "{LogsWhileFormatted}");
            tracing::error!(target: "log_record_test", "broken");
            tracing::warn!(target: SUMMARY_TARGET, "repeat count");
        });
        let seen: Vec<_> = logged_since(start)
            .events
            .into_iter()
            .filter(|event| event.target == "log_record_test")
            .map(|event| (event.level, event.message))
            .collect();
        assert_eq!(
            seen,
            [
                (LoggedLevel::Warning, "formatted count=2".to_owned()),
                (LoggedLevel::Error, "broken".to_owned()),
            ]
        );
    }
}
