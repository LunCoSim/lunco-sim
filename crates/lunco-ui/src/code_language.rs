//! How a language's source is coloured, line by line.

use bevy_egui::egui;
use lunco_theme::Theme;

/// What a piece of source is, for its colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CodeColor {
    Plain,
    /// Words that build the structure: `model`, `equation`, `fn`.
    Structure,
    /// Words that qualify a declaration: `parameter`, `const`.
    Modifier,
    /// Words that steer: `if`, `for`.
    Control,
    /// Operators and functions written as words: `and`, `der`.
    Operator,
    Type,
    /// A name that starts with a capital.
    Name,
    Number,
    Text,
    Comment,
    Punctuation,
}

impl CodeColor {
    pub(super) fn of(self, theme: &Theme) -> egui::Color32 {
        let colors = &theme.colors;
        match self {
            Self::Plain => theme.tokens.text,
            Self::Structure => colors.mauve,
            Self::Modifier => colors.yellow,
            Self::Control => colors.pink,
            Self::Operator => colors.teal,
            Self::Type => colors.blue,
            Self::Name => colors.sapphire,
            Self::Number => colors.peach,
            Self::Text => colors.green,
            Self::Comment => theme.tokens.text_subdued,
            Self::Punctuation => colors.lavender,
        }
    }
}

/// The words and marks of a language. A backslash in a text keeps the next
/// character from ending it.
#[derive(Debug, PartialEq)]
pub struct CodeLanguage {
    pub words: &'static [(CodeColor, &'static [&'static str])],
    pub line_comment: &'static str,
    pub block_comment: Option<(&'static str, &'static str)>,
    /// The marks around a text, and whether it may go over several lines.
    pub quotes: &'static [(char, bool)],
}

/// What a line starts inside of.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum LineStart {
    #[default]
    Code,
    Comment,
    Text(char),
}

fn in_word(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

impl CodeLanguage {
    /// Read one line, give each of its pieces, and return what the next line
    /// starts inside of.
    pub(super) fn read(
        &self,
        line: &str,
        start: LineStart,
        mut piece: impl FnMut(&str, CodeColor),
    ) -> LineStart {
        let mut rest = line;
        let mut inside = start;
        loop {
            match inside {
                LineStart::Comment => {
                    let close = self.block_comment.map_or("", |(_, close)| close);
                    let Some(end) = rest.find(close) else {
                        piece(rest, CodeColor::Comment);
                        return LineStart::Comment;
                    };
                    let (comment, after) = rest.split_at(end + close.len());
                    piece(comment, CodeColor::Comment);
                    (rest, inside) = (after, LineStart::Code);
                }
                LineStart::Text(quote) => {
                    let Some(end) = end_of_text(rest, quote) else {
                        piece(rest, CodeColor::Text);
                        let goes_on = self.quotes.contains(&(quote, true));
                        return if goes_on { inside } else { LineStart::Code };
                    };
                    let (text, after) = rest.split_at(end);
                    piece(text, CodeColor::Text);
                    (rest, inside) = (after, LineStart::Code);
                }
                LineStart::Code => {
                    let Some(first) = rest.chars().next() else {
                        return LineStart::Code;
                    };
                    if !self.line_comment.is_empty() && rest.starts_with(self.line_comment) {
                        piece(rest, CodeColor::Comment);
                        return LineStart::Code;
                    }
                    let opened = self
                        .block_comment
                        .filter(|(open, _)| rest.starts_with(open))
                        .map(|(open, _)| (open.len(), LineStart::Comment, CodeColor::Comment));
                    let opened = opened.or_else(|| {
                        let quoted = self.quotes.iter().any(|(quote, _)| *quote == first);
                        quoted.then(|| (first.len_utf8(), LineStart::Text(first), CodeColor::Text))
                    });
                    if let Some((mark, within, color)) = opened {
                        piece(&rest[..mark], color);
                        (rest, inside) = (&rest[mark..], within);
                        continue;
                    }
                    let (length, color) = self.word(rest, first);
                    piece(&rest[..length], color);
                    rest = &rest[length..];
                }
            }
        }
    }

    /// The length and the colour of the piece of code that `rest` starts with.
    fn word(&self, rest: &str, first: char) -> (usize, CodeColor) {
        let until = |ends: &dyn Fn(char) -> bool| rest.find(ends).unwrap_or(rest.len());
        if first.is_ascii_digit() {
            let mut before = first;
            let end = rest.find(|character: char| {
                let exponent = matches!(character, '+' | '-') && matches!(before, 'e' | 'E');
                before = character;
                !(in_word(character) || character == '.' || exponent)
            });
            return (end.unwrap_or(rest.len()), CodeColor::Number);
        }
        if in_word(first) {
            let length = until(&|character| !in_word(character));
            let word = &rest[..length];
            let known = self.words.iter().find(|(_, words)| words.contains(&word));
            let color = match known {
                Some((color, _)) => *color,
                None if first.is_uppercase() => CodeColor::Name,
                None => CodeColor::Plain,
            };
            return (length, color);
        }
        if first.is_whitespace() {
            let length = until(&|character| !character.is_whitespace());
            return (length, CodeColor::Plain);
        }
        (first.len_utf8(), CodeColor::Punctuation)
    }
}

/// Just after the closing quote.
fn end_of_text(rest: &str, quote: char) -> Option<usize> {
    let mut escaped = false;
    for (index, character) in rest.char_indices() {
        if escaped {
            escaped = false;
        } else if character == '\\' {
            escaped = true;
        } else if character == quote {
            return Some(index + character.len_utf8());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const LANGUAGE: CodeLanguage = CodeLanguage {
        words: &[(CodeColor::Structure, &["model", "end"])],
        line_comment: "//",
        block_comment: Some(("/*", "*/")),
        quotes: &[('"', true), ('\'', false)],
    };

    fn read(line: &str, start: LineStart) -> (Vec<(String, CodeColor)>, LineStart) {
        let mut pieces = Vec::new();
        let next = LANGUAGE.read(line, start, |text, color| {
            if !text.trim().is_empty() {
                pieces.push((text.to_owned(), color));
            }
        });
        (pieces, next)
    }

    #[test]
    fn a_line_is_read_in_pieces() {
        let (pieces, next) = read(r#"model Tank "a \" b" 1.5e-3+x // end"#, LineStart::Code);
        let expected = [
            ("model", CodeColor::Structure),
            ("Tank", CodeColor::Name),
            ("\"", CodeColor::Text),
            (r#"a \" b""#, CodeColor::Text),
            ("1.5e-3", CodeColor::Number),
            ("+", CodeColor::Punctuation),
            ("x", CodeColor::Plain),
            ("// end", CodeColor::Comment),
        ];
        assert_eq!(
            pieces,
            expected.map(|(text, color)| (text.to_owned(), color))
        );
        assert_eq!(next, LineStart::Code);
    }

    #[test]
    fn comments_and_texts_go_on_in_the_next_line() {
        assert_eq!(read("x /* one", LineStart::Code).1, LineStart::Comment);
        let (pieces, next) = read("two */ end", LineStart::Comment);
        assert_eq!(pieces[0], ("two */".to_owned(), CodeColor::Comment));
        assert_eq!(pieces[1], ("end".to_owned(), CodeColor::Structure));
        assert_eq!(next, LineStart::Code);
        assert_eq!(read("\"open", LineStart::Code).1, LineStart::Text('"'));
        assert_eq!(read("", LineStart::Text('"')).1, LineStart::Text('"'));
        // This quote ends with its line.
        assert_eq!(read("'open", LineStart::Code).1, LineStart::Code);
    }
}
