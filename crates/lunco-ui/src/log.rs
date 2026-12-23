//! Timestamped log entries and the rows a table shows for them.
//!
//! A producer attaches a severity, text, an optional model label and an
//! optional source location. A panel publishes [`LogBuffer::rows`] as the data
//! source of its table and decides what choosing a located entry does. Console,
//! diagnostics and other logs share this model without coupling the package to
//! a domain parser or document model.

use std::collections::VecDeque;

use lunco_exposure_core::ExposureValue;
use web_time::Instant;

/// Number of entries a [`LogBuffer`] retains unless told otherwise.
pub const MAX_LOG_ENTRIES: usize = 2000;

/// Severity for a log entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    /// Informational output — nothing wrong, just progress.
    Info,
    /// Non-fatal problem the user should notice.
    Warn,
    /// Something failed or is invalid.
    Error,
}

impl LogLevel {
    /// Compact severity tag shown in the table and the clipboard export.
    pub fn tag(self) -> &'static str {
        match self {
            Self::Info => "INFO",
            Self::Warn => "WARN",
            Self::Error => "ERR",
        }
    }

    /// The name stylesheets use, as in `table-row-error`.
    fn class(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }
}

/// A 1-based source position attached to a diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceLoc {
    /// 1-based source line.
    pub line: u32,
    /// 1-based source column.
    pub column: u32,
}

/// One timestamped line of user-facing log output.
#[derive(Debug, Clone)]
pub struct LogEntry {
    /// Time at which the entry was produced.
    pub at: Instant,
    /// Entry severity.
    pub level: LogLevel,
    /// Human-readable message.
    pub text: String,
    /// Optional model or document label.
    pub model: Option<String>,
    /// Optional source location.
    pub loc: Option<SourceLoc>,
}

/// Bounded rolling log for UI-facing messages. The default instance is the
/// application's console.
#[derive(bevy::prelude::Resource)]
pub struct LogBuffer {
    entries: VecDeque<LogEntry>,
    capacity: usize,
    /// Number of the front entry; numbers are never used twice.
    first: u64,
    /// Time of the first entry since the log was last empty.
    started: Option<Instant>,
}

impl Default for LogBuffer {
    fn default() -> Self {
        Self::with_capacity(MAX_LOG_ENTRIES)
    }
}

impl LogBuffer {
    /// A log that drops its oldest entry beyond `capacity` entries.
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            entries: VecDeque::new(),
            capacity,
            first: 0,
            started: None,
        }
    }

    /// Append an entry without attaching domain-specific metadata.
    pub fn push(&mut self, level: LogLevel, text: impl Into<String>) {
        self.append(LogEntry {
            at: Instant::now(),
            level,
            text: text.into(),
            model: None,
            loc: None,
        });
    }

    /// Append an informational entry.
    pub fn info(&mut self, text: impl Into<String>) {
        self.push(LogLevel::Info, text);
    }

    /// Append a warning entry.
    pub fn warn(&mut self, text: impl Into<String>) {
        self.push(LogLevel::Warn, text);
    }

    /// Append an error entry.
    pub fn error(&mut self, text: impl Into<String>) {
        self.push(LogLevel::Error, text);
    }

    /// Append a fully populated entry and evict the oldest entry at capacity.
    pub fn append(&mut self, entry: LogEntry) {
        if self.entries.len() >= self.capacity {
            self.entries.pop_front();
            self.first += 1;
        }
        self.started.get_or_insert(entry.at);
        self.entries.push_back(entry);
    }

    /// Remove all entries.
    pub fn clear(&mut self) {
        self.first += self.entries.len() as u64;
        self.entries.clear();
        self.started = None;
    }

    /// Borrow entries in chronological order.
    pub fn entries(&self) -> &VecDeque<LogEntry> {
        &self.entries
    }

    /// The entry with the number its rows carry as `entry`.
    pub fn entry(&self, number: u64) -> Option<&LogEntry> {
        let place = number.checked_sub(self.first)?;
        self.entries.get(usize::try_from(place).ok()?)
    }

    fn seconds(&self, entry: &LogEntry) -> f32 {
        self.started
            .map(|start| entry.at.saturating_duration_since(start).as_secs_f32())
            .unwrap_or_default()
    }

    /// One table row per line of text, keyed by entry number and line. The first
    /// line of an entry carries its time, level, model and location; every line
    /// carries `class` for the row's style.
    pub fn rows(&self) -> Vec<ExposureValue> {
        let mut rows = Vec::with_capacity(self.entries.len());
        for (number, entry) in (self.first..).zip(&self.entries) {
            for (line, text) in entry.text.lines().enumerate() {
                let head = |value: String| if line == 0 { value } else { String::new() };
                rows.push(ExposureValue::Map(
                    [
                        ("key", format!("{number}.{line}")),
                        ("class", entry.level.class().to_owned()),
                        ("time", head(format!("+{:.2} s", self.seconds(entry)))),
                        ("level", head(entry.level.tag().to_owned())),
                        ("model", head(entry.model.clone().unwrap_or_default())),
                        (
                            "at",
                            head(
                                entry
                                    .loc
                                    .map(|loc| format!("{}:{}", loc.line, loc.column))
                                    .unwrap_or_default(),
                            ),
                        ),
                        ("text", text.to_owned()),
                    ]
                    .into_iter()
                    .map(|(name, value)| (name.to_owned(), ExposureValue::Text(value)))
                    .collect(),
                ));
            }
        }
        rows
    }

    /// All entries as text for the clipboard.
    pub fn plain_text(&self) -> String {
        let mut output = String::new();
        for entry in &self.entries {
            output.push_str(&format!(
                "[+{:>6.2}s] {} ",
                self.seconds(entry),
                entry.level.tag()
            ));
            if let Some(model) = entry.model.as_deref() {
                output.push_str(&format!("[{model}] "));
            }
            if let Some(loc) = entry.loc {
                output.push_str(&format!("L{}:{} ", loc.line, loc.column));
            }
            output.push_str(&entry.text);
            output.push('\n');
        }
        output
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_keep_their_keys_while_old_entries_leave() {
        let mut log = LogBuffer::with_capacity(2);
        log.info("one");
        log.error("two\nSuggestion: fix it");
        let field = |rows: &[ExposureValue], at: usize, name: &str| match &rows[at] {
            ExposureValue::Map(fields) => fields
                .iter()
                .find(|(field, _)| field == name)
                .map(|(_, value)| value.render())
                .unwrap(),
            _ => unreachable!(),
        };
        let rows = log.rows();
        assert_eq!(rows.len(), 3);
        assert_eq!(field(&rows, 2, "key"), "1.1");
        assert_eq!(field(&rows, 2, "class"), "error");
        assert_eq!(field(&rows, 2, "level"), "");

        log.warn("three");
        assert_eq!(field(&log.rows(), 0, "key"), "1.0");
        assert_eq!(log.entry(2).unwrap().text, "three");
        assert!(log.entry(0).is_none());

        log.clear();
        assert!(log.rows().is_empty());
        log.info("four");
        assert_eq!(field(&log.rows(), 0, "key"), "3.0");
    }
}
