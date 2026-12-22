//! The console log layer shared by the headless and windowed hosts.

use std::borrow::Cow;
use std::io::{self, IsTerminal, Write};

use bevy::log::tracing::Subscriber;
use bevy::log::tracing_subscriber::{Layer, fmt, registry::LookupSpan};

use crate::log_dedup::DedupFilter;

/// Printed where a message had a line break.
const LINE_BREAK: &str = " ⏎ ";

/// One line per event on stderr, without repeated WARN/ERROR lines.
///
/// Bevy's default layer always writes ANSI colour codes, which pepper a log
/// captured to a file or pipe. Colour is for a real terminal only, and
/// `NO_COLOR` turns it off there too.
pub fn console_layer<S>() -> impl Layer<S>
where
    S: Subscriber + for<'span> LookupSpan<'span>,
{
    let ansi = io::stderr().is_terminal() && std::env::var_os("NO_COLOR").is_none();
    fmt::Layer::default()
        .with_ansi(ansi)
        .with_writer(|| OneLine(io::stderr()))
        .with_filter(DedupFilter)
}

/// Writes each formatted event as one line. The format layer hands over a
/// whole event per write, so a break before the last byte is part of a message.
struct OneLine<W>(W);

impl<W: Write> Write for OneLine<W> {
    fn write(&mut self, event: &[u8]) -> io::Result<usize> {
        self.0.write_all(&one_line(event))?;
        Ok(event.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

fn one_line(event: &[u8]) -> Cow<'_, [u8]> {
    let Ok(text) = std::str::from_utf8(event) else {
        return Cow::Borrowed(event);
    };
    let body = text.trim_end_matches(['\n', '\r']);
    if !body.contains('\n') {
        return Cow::Borrowed(event);
    }
    let mut line = body
        .lines()
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(LINE_BREAK);
    line.push('\n');
    Cow::Owned(line.into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_with_line_breaks_stays_on_one_line() {
        let folded = |text: &str| {
            let mut out = OneLine(Vec::new());
            out.write_all(text.as_bytes()).unwrap();
            String::from_utf8(out.0).unwrap()
        };
        assert_eq!(
            folded("WARN css: invalid value\n   |\n\n12 | max-height: none\n"),
            "WARN css: invalid value ⏎ | ⏎ 12 | max-height: none\n"
        );
        assert_eq!(folded("INFO one line\n"), "INFO one line\n");
    }
}
