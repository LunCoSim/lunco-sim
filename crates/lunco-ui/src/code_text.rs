//! The texts that code editors show: their lines, selection, history and marks.

use super::code_language::{CodeLanguage, LineStart};
use bevy::platform::collections::HashMap;
use bevy::prelude::{Resource, Vec2};
use lunco_doc::{Diagnostic, DiagnosticSeverity};
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

/// Spaces between two tab stops, and those one step of indentation adds.
const TAB: usize = 4;
const INDENT: &str = "  ";
/// Edits that can be undone.
const HISTORY: usize = 2000;

/// A place between two characters: a line from 0 and a byte of it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct CodePosition {
    pub line: usize,
    pub byte: usize,
}

impl CodePosition {
    pub fn new(line: usize, byte: usize) -> Self {
        Self { line, byte }
    }

    /// Where `text` ends when it starts here.
    fn after(self, text: &str) -> Self {
        match text.rsplit_once('\n') {
            Some((before, last)) => {
                Self::new(self.line + before.matches('\n').count() + 1, last.len())
            }
            None => Self::new(self.line, self.byte + text.len()),
        }
    }
}

/// How bad what a mark tells about is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CodeMarkKind {
    Note,
    Warning,
    Error,
}

/// A message about one line, shown on it and beside its number.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeMark {
    /// From 0.
    pub line: usize,
    pub kind: CodeMarkKind,
    pub message: String,
}

impl CodeMark {
    /// The mark of a diagnostic that names a line.
    pub fn of(diagnostic: &Diagnostic, message: String) -> Option<Self> {
        Some(Self {
            line: diagnostic.line?.max(1) as usize - 1,
            kind: match diagnostic.severity {
                DiagnosticSeverity::Error => CodeMarkKind::Error,
                DiagnosticSeverity::Warning => CodeMarkKind::Warning,
                DiagnosticSeverity::Info | DiagnosticSeverity::Hint => CodeMarkKind::Note,
            },
            message,
        })
    }
}

/// How a text is shown and typed in.
#[derive(Clone, Debug, PartialEq)]
pub struct CodeOptions {
    pub read_only: bool,
    /// Break long lines instead of scrolling sideways.
    pub wrap: bool,
    /// A new line starts as far in as the one before it.
    pub auto_indent: bool,
    /// Relative to the theme's code font size.
    pub scale: f64,
    pub language: Option<&'static CodeLanguage>,
}

impl Default for CodeOptions {
    fn default() -> Self {
        Self {
            read_only: false,
            wrap: false,
            auto_indent: true,
            scale: 1.0,
            language: None,
        }
    }
}

impl CodeOptions {
    /// The smallest and largest [`Self::scale`].
    pub const SCALES: [f64; 2] = [0.5, 3.0];
}

struct Edit {
    at: CodePosition,
    removed: String,
    inserted: String,
    /// The anchor and the caret before it.
    before: [CodePosition; 2],
}

/// How the caret moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Move {
    Left,
    Right,
    WordLeft,
    WordRight,
    /// Up or down by rows.
    Rows(isize),
    RowStart,
    RowEnd,
    Start,
    End,
}

/// What to bring into view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Reveal {
    /// Scroll no more than needed.
    Near,
    /// Into the middle, unless it is in view.
    Middle,
}

/// The search of one text.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Search {
    pub(super) query: String,
    /// Whether what is typed goes to the query.
    pub(super) typing: bool,
    /// The query is only proposed; what is typed replaces it.
    proposed: bool,
}

/// One text, with all that an editor of it needs to go on where it was.
pub struct RuntimeUiCodeText {
    /// Without line feeds. A line of a file with carriage returns keeps its own.
    lines: Vec<String>,
    /// What each line starts inside of.
    starts: Vec<LineStart>,
    caret: CodePosition,
    anchor: CodePosition,
    /// The column that moves up and down keep to.
    column: Option<usize>,
    undo: Vec<Edit>,
    redo: Vec<Edit>,
    /// The next typed character is undone apart from the last.
    parted: bool,
    options: CodeOptions,
    marks: Vec<CodeMark>,
    /// Text that an input method is composing at the caret.
    pub(super) compose: String,
    pub(super) search: Option<Search>,
    pub(super) reveal: Option<Reveal>,
    pub(super) scroll: Vec2,
    pub(super) focused: bool,
    pub(super) wants_focus: bool,
    pub(super) commands: Vec<CodeCommand>,
    revision: u64,
    stamp: u64,
    /// The columns of the view.
    columns: usize,
    rows: Rows,
}

/// Which rows the lines are broken into.
#[derive(Default)]
struct Rows {
    /// The columns of a row, or 0 while lines are not broken.
    columns: usize,
    /// The first row of each line, and the number of rows.
    first: Vec<usize>,
    /// The columns of the longest line.
    widest: usize,
    made_for: Option<(u64, usize)>,
}

/// What the owner of a text or a toolbar can do with it besides typing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodeCommand {
    Copy,
    Cut,
    Paste,
    SelectAll,
    Undo,
    Redo,
    Find,
    FindNext,
    FindPrevious,
}

impl CodeCommand {
    pub const ALL: [(&'static str, Self); 9] = [
        ("copy", Self::Copy),
        ("cut", Self::Cut),
        ("paste", Self::Paste),
        ("select_all", Self::SelectAll),
        ("undo", Self::Undo),
        ("redo", Self::Redo),
        ("find", Self::Find),
        ("find_next", Self::FindNext),
        ("find_previous", Self::FindPrevious),
    ];
}

/// Columns a character takes at a column; a tab reaches the next stop.
fn columns(character: char, at: usize) -> usize {
    match character {
        '\t' => TAB - at % TAB,
        '\u{1100}'..='\u{115f}'
        | '\u{2e80}'..='\u{a4cf}'
        | '\u{ac00}'..='\u{d7a3}'
        | '\u{f900}'..='\u{faff}'
        | '\u{fe30}'..='\u{fe6f}'
        | '\u{ff00}'..='\u{ff60}'
        | '\u{1f300}'..='\u{1faff}'
        | '\u{20000}'..='\u{3fffd}' => 2,
        _ => 1,
    }
}

fn width(text: &str) -> usize {
    text.chars()
        .fold(0, |at, character| at + columns(character, at))
}

/// Where the rows of a line after its first begin.
fn breaks(line: &str, limit: usize) -> Vec<usize> {
    let mut out = Vec::new();
    // No character is wider than a tab.
    if limit == 0 || line.len() * TAB <= limit || (width(line) <= limit) {
        return out;
    }
    let (mut row, mut at, mut place) = (0, 0, None);
    for (byte, character) in line.char_indices() {
        let wide = columns(character, at);
        if at + wide > limit && byte > row {
            row = place.filter(|place| *place > row).unwrap_or(byte);
            out.push(row);
            at = width(&line[row..byte]);
        }
        at += columns(character, at);
        if !character.is_alphanumeric() && character != '_' {
            place = Some(byte + character.len_utf8());
        }
    }
    out
}

fn split(text: &str) -> Vec<String> {
    text.split('\n').map(str::to_owned).collect()
}

impl RuntimeUiCodeText {
    pub fn new(text: &str, options: CodeOptions) -> Self {
        let lines = split(text);
        let mut made = Self {
            starts: vec![LineStart::Code; lines.len()],
            lines,
            caret: CodePosition::default(),
            anchor: CodePosition::default(),
            column: None,
            undo: Vec::new(),
            redo: Vec::new(),
            parted: false,
            options,
            marks: Vec::new(),
            compose: String::new(),
            search: None,
            reveal: None,
            scroll: Vec2::ZERO,
            focused: false,
            wants_focus: false,
            commands: Vec::new(),
            revision: 0,
            stamp: 0,
            columns: 80,
            rows: Rows::default(),
        };
        made.read_all();
        made
    }

    /// The whole text, with the line ends it came with.
    pub fn text(&self) -> String {
        self.lines.join("\n")
    }

    /// Counts the changes of the text, whoever made them.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Counts everything that changes what is shown.
    pub(super) fn stamp(&self) -> u64 {
        self.stamp
    }

    /// Whether the keyboard writes into it.
    pub fn focused(&self) -> bool {
        self.focused
    }

    /// Let the keyboard write into it, once an element shows it.
    pub fn request_focus(&mut self) {
        self.wants_focus = true;
    }

    pub fn caret(&self) -> CodePosition {
        self.caret
    }

    pub fn line_count(&self) -> usize {
        self.lines.len()
    }

    /// The line without its end.
    pub fn line(&self, line: usize) -> &str {
        let line = &self.lines[line];
        line.strip_suffix('\r').unwrap_or(line)
    }

    /// The first and the last place of the selection.
    pub fn selection(&self) -> Range<CodePosition> {
        self.caret.min(self.anchor)..self.caret.max(self.anchor)
    }

    pub fn selected_text(&self) -> String {
        let Range { start, end } = self.selection();
        self.between(start, end)
    }

    fn between(&self, from: CodePosition, to: CodePosition) -> String {
        if from.line == to.line {
            return self.lines[from.line][from.byte..to.byte].to_owned();
        }
        let mut out = self.lines[from.line][from.byte..].to_owned();
        for line in &self.lines[from.line + 1..to.line] {
            out.push('\n');
            out += line;
        }
        out.push('\n');
        out + &self.lines[to.line][..to.byte]
    }

    pub fn options(&self) -> &CodeOptions {
        &self.options
    }

    pub fn set_options(&mut self, options: CodeOptions) {
        if self.options == options {
            return;
        }
        let relit = self.options.language != options.language;
        self.options = options;
        self.stamp += 1;
        if relit {
            self.read_all();
        }
    }

    pub fn marks(&self) -> &[CodeMark] {
        &self.marks
    }

    pub fn set_marks(&mut self, marks: Vec<CodeMark>) {
        if self.marks != marks {
            self.marks = marks;
            self.stamp += 1;
        }
    }

    /// The worst mark of a line.
    pub(super) fn mark(&self, line: usize) -> Option<CodeMarkKind> {
        let marks = self.marks.iter().filter(|mark| mark.line == line);
        marks.map(|mark| mark.kind).max()
    }

    /// Give the text that something else than this editor made of it. What
    /// stays the same keeps the caret, and the change can be undone.
    pub fn set_text(&mut self, text: &str) {
        let old = self.text();
        if old == text {
            return;
        }
        let same = |mut pairs: Box<dyn Iterator<Item = (u8, u8)> + '_>| {
            let mut count = 0;
            while pairs.next().is_some_and(|(old, new)| old == new) {
                count += 1;
            }
            count
        };
        let mut start = same(Box::new(old.bytes().zip(text.bytes())));
        while !(old.is_char_boundary(start) && text.is_char_boundary(start)) {
            start -= 1;
        }
        let (old_rest, new_rest) = (&old[start..], &text[start..]);
        let mut end = same(Box::new(old_rest.bytes().rev().zip(new_rest.bytes().rev())));
        while !(old_rest.is_char_boundary(old_rest.len() - end)
            && new_rest.is_char_boundary(new_rest.len() - end))
        {
            end -= 1;
        }
        let from = self.position_at(start);
        let to = self.position_at(old.len() - end);
        let kept = [self.anchor, self.caret];
        self.parted = true;
        self.edit(from, to, &new_rest[..new_rest.len() - end]);
        self.parted = true;
        let ended = self.caret;
        let [anchor, caret] = kept.map(|at| match at {
            at if at <= from => at,
            at if at < to => from,
            at if at.line == to.line => {
                CodePosition::new(ended.line, ended.byte + at.byte - to.byte)
            }
            at => CodePosition::new(at.line + ended.line - to.line, at.byte),
        });
        (self.anchor, self.caret) = (anchor, caret);
        self.reveal = None;
    }

    /// The place that many bytes into the text, or its end.
    pub fn position_at(&self, offset: usize) -> CodePosition {
        let mut rest = offset;
        for (line, text) in self.lines.iter().enumerate() {
            if rest <= text.len() {
                while !text.is_char_boundary(rest) {
                    rest -= 1;
                }
                return CodePosition::new(line, rest);
            }
            rest -= text.len() + 1;
        }
        self.end()
    }

    /// How many bytes into the text a place is.
    pub fn offset_of(&self, at: CodePosition) -> usize {
        let before = self.lines[..at.line].iter().map(|line| line.len() + 1);
        before.sum::<usize>() + at.byte
    }

    /// The place of a character, by its line and column from 1.
    pub fn place(&self, line: u32, column: u32) -> CodePosition {
        let line = (line.max(1) as usize - 1).min(self.lines.len() - 1);
        let mut characters = self.line(line).char_indices();
        let at = characters.nth(column.max(1) as usize - 1);
        CodePosition::new(line, at.map_or(self.line(line).len(), |(byte, _)| byte))
    }

    /// Where the text ends.
    pub fn end(&self) -> CodePosition {
        let line = self.lines.len() - 1;
        CodePosition::new(line, self.line(line).len())
    }

    /// The nearest place that the caret can be at.
    fn valid(&self, at: CodePosition) -> CodePosition {
        if at.line >= self.lines.len() {
            return self.end();
        }
        let line = self.line(at.line);
        let mut byte = at.byte.min(line.len());
        while !line.is_char_boundary(byte) {
            byte -= 1;
        }
        CodePosition::new(at.line, byte)
    }

    /// Select from `anchor` to `caret` and bring the caret into view.
    pub fn select(&mut self, anchor: CodePosition, caret: CodePosition) {
        self.put(anchor, caret);
        self.reveal = Some(Reveal::Middle);
    }

    fn put(&mut self, anchor: CodePosition, caret: CodePosition) {
        (self.anchor, self.caret) = (self.valid(anchor), self.valid(caret));
        self.column = None;
        self.parted = true;
        self.touched();
    }

    pub(super) fn touched(&mut self) {
        self.stamp += 1;
        self.reveal = Some(Reveal::Near);
    }

    // ---- Edits ----

    /// Put `text` in place of what is between, and return that.
    fn splice(&mut self, from: CodePosition, to: CodePosition, text: &str) -> String {
        let removed = self.between(from, to);
        let head = &self.lines[from.line][..from.byte];
        let tail = &self.lines[to.line][to.byte..];
        let lines = split(&format!("{head}{text}{tail}"));
        let ended = from.after(text);
        // Marks stay with the line they are about.
        for mark in &mut self.marks {
            if mark.line > to.line || (mark.line == to.line && from.byte == 0 && to == from) {
                mark.line = mark.line + ended.line - to.line;
            } else if mark.line > from.line {
                mark.line = from.line;
            }
        }
        let count = lines.len();
        self.lines.splice(from.line..=to.line, lines);
        let start = self.starts[from.line];
        let starts = std::iter::repeat_n(start, count);
        self.starts.splice(from.line..=to.line, starts);
        self.read(from.line, count);
        self.caret = ended;
        self.anchor = ended;
        self.column = None;
        self.revision += 1;
        self.touched();
        removed
    }

    fn read_all(&mut self) {
        self.starts.fill(LineStart::Code);
        self.read(0, self.lines.len());
    }

    /// Find out what the lines after `line` start inside of, at least `count`
    /// of them and on until nothing changes.
    fn read(&mut self, line: usize, count: usize) {
        let Some(language) = self.options.language else {
            return;
        };
        for at in line..self.lines.len() - 1 {
            let next = language.read(self.line(at), self.starts[at], |_, _| {});
            if at + 1 >= line + count && self.starts[at + 1] == next {
                break;
            }
            self.starts[at + 1] = next;
        }
    }

    pub(super) fn line_start(&self, line: usize) -> LineStart {
        self.starts[line]
    }

    fn edit(&mut self, from: CodePosition, to: CodePosition, text: &str) {
        let before = [self.anchor, self.caret];
        let removed = self.splice(from, to, text);
        self.redo.clear();
        let one = text.graphemes(true).count() == 1 && text != "\n";
        // What is typed in one go is undone in one.
        if let Some(last) = self.undo.last_mut()
            && one
            && !self.parted
            && removed.is_empty()
            && last.at.after(&last.inserted) == from
        {
            last.inserted += text;
            return;
        }
        self.parted = !one;
        self.undo.push(Edit {
            at: from,
            removed,
            inserted: text.to_owned(),
            before,
        });
        if self.undo.len() > HISTORY {
            self.undo.remove(0);
        }
    }

    /// Replace the selection.
    pub fn insert(&mut self, text: &str) {
        if self.options.read_only {
            return;
        }
        let Range { start, end } = self.selection();
        self.edit(start, end, text);
    }

    pub(super) fn paste(&mut self, text: &str) {
        // A pasted text gets the line ends of the file.
        let mut text = text.replace("\r\n", "\n").replace('\r', "\n");
        if self.lines[0].ends_with('\r') {
            text = text.replace('\n', "\r\n");
        }
        self.parted = true;
        self.insert(&text);
        self.parted = true;
    }

    pub(super) fn new_line(&mut self) {
        let start = self.selection().start;
        let line = self.line(start.line);
        let mut text = if self.lines[start.line].ends_with('\r') {
            "\r\n".to_owned()
        } else {
            "\n".to_owned()
        };
        if self.options.auto_indent {
            let before = &line[..start.byte];
            text += &before[..before.len() - before.trim_start().len()];
        }
        self.insert(&text);
    }

    /// Remove the selection, or else what lies on the way of `by`.
    pub(super) fn delete(&mut self, by: Move) {
        if self.options.read_only {
            return;
        }
        let Range { start, end } = self.selection();
        let (from, to) = if start == end {
            let other = self.moved(by);
            (start.min(other), start.max(other))
        } else {
            (start, end)
        };
        if from != to {
            self.parted = true;
            self.edit(from, to, "");
        }
    }

    /// Move the selected lines in or out, or indent at the caret.
    pub(super) fn indent(&mut self, out: bool) {
        if self.options.read_only {
            return;
        }
        let Range { start, end } = self.selection();
        if !out && start.line == end.line {
            let column = width(&self.line(start.line)[..start.byte]);
            self.parted = true;
            self.insert(&" ".repeat(INDENT.len() - column % INDENT.len()));
            return;
        }
        // A selection that ends before a line's first character leaves it out.
        let last = if end.byte == 0 && end.line > start.line {
            end.line - 1
        } else {
            end.line
        };
        let old = &self.lines[start.line..=last];
        let taken = |line: &str| match line.strip_prefix('\t') {
            Some(_) => 1,
            None => line.len() - line.trim_start_matches(' ').len(),
        };
        let new = old.iter().map(|line| match out {
            true => line[taken(line).min(INDENT.len())..].to_owned(),
            false if line.trim().is_empty() => line.clone(),
            false => format!("{INDENT}{line}"),
        });
        let new = new.collect::<Vec<_>>();
        if new == old {
            return;
        }
        let moved = |at: CodePosition| {
            let Some(line) = at
                .line
                .checked_sub(start.line)
                .filter(|line| *line < new.len())
            else {
                return at;
            };
            let byte = (at.byte + new[line].len()).saturating_sub(old[line].len());
            CodePosition::new(at.line, if at.byte == 0 { 0 } else { byte })
        };
        let (anchor, caret) = (moved(self.anchor), moved(self.caret));
        let to = CodePosition::new(last, self.lines[last].len());
        self.parted = true;
        self.edit(CodePosition::new(start.line, 0), to, &new.join("\n"));
        self.put(anchor, caret);
    }

    pub(super) fn step(&mut self, back: bool) {
        let from = if back { &mut self.undo } else { &mut self.redo };
        let Some(edit) = from.pop().filter(|_| !self.options.read_only) else {
            return;
        };
        let (old, new) = if back {
            (&edit.inserted, &edit.removed)
        } else {
            (&edit.removed, &edit.inserted)
        };
        self.splice(edit.at, edit.at.after(old), new);
        self.parted = true;
        if back {
            [self.anchor, self.caret] = edit.before;
            self.redo.push(edit);
        } else {
            self.undo.push(edit);
        }
    }

    // ---- The caret ----

    pub(super) fn move_caret(&mut self, by: Move, select: bool) {
        // Several keys can come in one frame.
        self.lay_out(self.columns);
        let selection = self.selection();
        let to = match by {
            // The arrow keys leave a selection at its end.
            Move::Left if !select && !selection.is_empty() => selection.start,
            Move::Right if !select && !selection.is_empty() => selection.end,
            by => self.moved(by),
        };
        let column = match by {
            Move::Rows(_) => Some(self.column.unwrap_or_else(|| self.row_column(self.caret))),
            _ => None,
        };
        self.put(if select { self.anchor } else { to }, to);
        self.column = column;
    }

    pub(super) fn set_caret(&mut self, to: CodePosition, select: bool) {
        self.put(if select { self.anchor } else { to }, to);
    }

    pub(super) fn select_all(&mut self) {
        self.put(CodePosition::default(), self.end());
        self.reveal = None;
    }

    pub(super) fn select_word(&mut self, at: CodePosition) {
        let line = self.line(at.line);
        let words = line.split_word_bound_indices();
        let word = words
            .take_while(|(start, _)| *start <= at.byte)
            .last()
            .map_or(0..0, |(start, word)| start..start + word.len());
        self.put(
            CodePosition::new(at.line, word.start),
            CodePosition::new(at.line, word.end),
        );
    }

    /// Select a line with its end.
    pub(super) fn select_line(&mut self, line: usize) {
        let next = CodePosition::new(line + 1, 0);
        self.put(CodePosition::new(line, 0), next);
    }

    /// Where the caret comes to.
    fn moved(&self, by: Move) -> CodePosition {
        let CodePosition { line, byte } = self.caret;
        let text = self.line(line);
        let to = |byte| CodePosition::new(line, byte);
        match by {
            Move::Left | Move::WordLeft if byte == 0 => match line {
                0 => self.caret,
                _ => CodePosition::new(line - 1, self.line(line - 1).len()),
            },
            Move::Right | Move::WordRight if byte == text.len() => {
                if line + 1 == self.lines.len() {
                    self.caret
                } else {
                    CodePosition::new(line + 1, 0)
                }
            }
            Move::Left => {
                let last = text[..byte].grapheme_indices(true).next_back();
                to(last.map_or(0, |(start, _)| start))
            }
            Move::Right => {
                let next = text[byte..].graphemes(true).next();
                to(byte + next.map_or(0, str::len))
            }
            Move::WordLeft => {
                let mut words = text[..byte].split_word_bound_indices().rev();
                let word = words.find(|(_, word)| !word.trim().is_empty());
                to(word.map_or(0, |(start, _)| start))
            }
            Move::WordRight => {
                let mut words = text[byte..].split_word_bound_indices();
                let word = words.find(|(_, word)| !word.trim().is_empty());
                to(word.map_or(text.len(), |(start, word)| byte + start + word.len()))
            }
            Move::Rows(rows) => {
                let row = self.row_of(self.caret).saturating_add_signed(rows);
                let last = self.row_count() - 1;
                let column = self.column.unwrap_or_else(|| self.row_column(self.caret));
                let (line, range) = self.row(row.min(last));
                let mut byte = range.end;
                let mut at = 0;
                for (index, character) in self.line(line)[range.clone()].char_indices() {
                    let wide = columns(character, at);
                    if at + wide.div_ceil(2) > column {
                        byte = range.start + index;
                        break;
                    }
                    at += wide;
                }
                // The end of a broken row is the start of the next.
                if byte == range.end && byte < self.line(line).len() {
                    let last = self.line(line)[range.clone()]
                        .grapheme_indices(true)
                        .next_back();
                    byte = range.start + last.map_or(0, |(start, _)| start);
                }
                self.valid(CodePosition::new(line, byte))
            }
            Move::RowStart => {
                let (_, range) = self.row(self.row_of(self.caret));
                let row = &text[range.clone()];
                let first = range.start + row.len() - row.trim_start().len();
                // Once more goes in front of the indentation.
                to(if byte == first || range.start > 0 {
                    range.start
                } else {
                    first
                })
            }
            Move::RowEnd => {
                let (_, range) = self.row(self.row_of(self.caret));
                let last = text[range.clone()].grapheme_indices(true).next_back();
                to(match last {
                    Some((start, _)) if range.end < text.len() => range.start + start,
                    _ => range.end,
                })
            }
            Move::Start => CodePosition::default(),
            Move::End => self.end(),
        }
    }

    // ---- Rows ----

    /// Break the lines for a view that wide, if they are to be broken.
    pub(super) fn lay_out(&mut self, columns: usize) {
        self.columns = columns;
        let columns = if self.options.wrap { columns.max(8) } else { 0 };
        if self.rows.made_for == Some((self.revision, columns)) {
            return;
        }
        let mut first = Vec::with_capacity(self.lines.len() + 1);
        let (mut row, mut widest) = (0, 0);
        for line in 0..self.lines.len() {
            first.push(row);
            let text = self.line(line);
            row += 1 + breaks(text, columns).len();
            if columns == 0 && text.len() * TAB > widest {
                widest = widest.max(width(text));
            }
        }
        first.push(row);
        self.rows = Rows {
            columns,
            first,
            widest,
            made_for: Some((self.revision, columns)),
        };
        self.stamp += 1;
    }

    pub(super) fn row_count(&self) -> usize {
        self.rows.first.last().copied().unwrap_or(1)
    }

    /// The columns of the longest line, while lines are not broken.
    pub(super) fn widest(&self) -> usize {
        self.rows.widest
    }

    /// The line that a row belongs to, and the bytes of it that it shows.
    pub(super) fn row(&self, row: usize) -> (usize, Range<usize>) {
        let line = self.rows.first.partition_point(|first| *first <= row);
        let line = line.saturating_sub(1).min(self.lines.len() - 1);
        let text = self.line(line);
        let breaks = breaks(text, self.rows.columns);
        let part = row - self.rows.first.get(line).copied().unwrap_or(0);
        let start = match part {
            0 => 0,
            _ => breaks.get(part - 1).copied().unwrap_or(text.len()),
        };
        let end = breaks.get(part).copied().unwrap_or(text.len());
        (line, start..end)
    }

    pub(super) fn row_of(&self, at: CodePosition) -> usize {
        let breaks = breaks(self.line(at.line), self.rows.columns);
        let part = breaks.partition_point(|start| *start <= at.byte);
        self.rows.first.get(at.line).copied().unwrap_or(0) + part
    }

    fn row_column(&self, at: CodePosition) -> usize {
        let (line, range) = self.row(self.row_of(at));
        width(&self.line(line)[range.start..at.byte])
    }

    // ---- Search ----

    /// The places of the query in a line. Small letters find capitals too.
    pub(super) fn found_in(&self, line: usize) -> Vec<Range<usize>> {
        let Some(search) = self
            .search
            .as_ref()
            .filter(|search| !search.query.is_empty())
        else {
            return Vec::new();
        };
        let exact = search.query.chars().any(char::is_uppercase);
        let same = |a: char, b: char| a == b || (!exact && a.to_lowercase().eq(b.to_lowercase()));
        let text = self.line(line);
        let mut out = Vec::new();
        let mut from = 0;
        while let Some(first) = text[from..].chars().next() {
            let mut rest = text[from..].chars();
            let mut length = 0;
            let here = search.query.chars().all(|wanted| {
                let character = rest.next();
                length += character.map_or(0, char::len_utf8);
                character.is_some_and(|character| same(character, wanted))
            });
            if here {
                out.push(from..from + length);
                from += length;
            } else {
                from += first.len_utf8();
            }
        }
        out
    }

    /// Select the next place of the query, or the one before; `stay` accepts
    /// the one that is selected.
    pub(super) fn find(&mut self, back: bool, stay: bool) {
        let count = self.lines.len();
        let Range { start, end } = self.selection();
        let at = if stay || back { start } else { end };
        for step in 0..=count {
            let line = if back {
                (at.line + count - step % count) % count
            } else {
                (at.line + step) % count
            };
            let found = self.found_in(line);
            let mut found = found.into_iter().filter(|found| match (step, back) {
                (0, false) => found.start >= at.byte,
                (0, true) => found.start < at.byte,
                _ => true,
            });
            let found = if back {
                found.next_back()
            } else {
                found.next()
            };
            if let Some(found) = found {
                self.put(
                    CodePosition::new(line, found.start),
                    CodePosition::new(line, found.end),
                );
                self.reveal = Some(Reveal::Middle);
                return;
            }
        }
        self.touched();
    }

    /// Which place of the query is selected, from 1, and how many there are.
    pub(super) fn found(&self) -> (usize, usize) {
        let selection = self.selection();
        let (mut current, mut count) = (0, 0);
        for line in 0..self.lines.len() {
            for found in self.found_in(line) {
                count += 1;
                let start = CodePosition::new(line, found.start);
                if start == selection.start && CodePosition::new(line, found.end) == selection.end {
                    current = count;
                }
            }
        }
        (current, count)
    }

    pub(super) fn open_search(&mut self) {
        let selected = self.selected_text();
        let old = self.search.take().map(|search| search.query);
        let query = if selected.is_empty() || selected.contains('\n') {
            old.unwrap_or_default()
        } else {
            selected
        };
        self.search = Some(Search {
            proposed: !query.is_empty(),
            query,
            typing: true,
        });
        self.find(false, true);
    }

    /// Change the query and go to its first place from here on.
    pub(super) fn search_for(&mut self, change: impl FnOnce(&mut String)) {
        if let Some(search) = &mut self.search {
            if std::mem::take(&mut search.proposed) {
                search.query.clear();
            }
            change(&mut search.query);
            self.find(false, true);
        }
    }
}

/// The part of a line that a row shows, with its tabs as spaces.
pub(super) struct Shown<'a> {
    text: &'a str,
}

impl<'a> Shown<'a> {
    pub(super) fn new(text: &'a str) -> Self {
        Self { text }
    }

    /// The byte of what is shown for a byte of the text.
    pub(super) fn byte(&self, of: usize) -> usize {
        let (mut at, mut out) = (0, 0);
        for character in self.text[..of.min(self.text.len())].chars() {
            let wide = columns(character, at);
            at += wide;
            out += if character == '\t' {
                wide
            } else {
                character.len_utf8()
            };
        }
        out
    }

    /// The byte of the text for a byte of what is shown.
    pub(super) fn source(&self, byte: usize) -> usize {
        let (mut at, mut out) = (0, 0);
        for (index, character) in self.text.char_indices() {
            let wide = columns(character, at);
            let length = if character == '\t' {
                wide
            } else {
                character.len_utf8()
            };
            // The nearer end of a tab.
            if out + length.div_ceil(2) > byte {
                return index;
            }
            at += wide;
            out += length;
        }
        self.text.len()
    }
}

/// `text` with its tabs as spaces, when it starts at column `at`; the column
/// after it.
pub(super) fn show_tabs(text: &str, mut at: usize, out: &mut String) -> usize {
    for character in text.chars() {
        let wide = columns(character, at);
        if character == '\t' {
            out.extend(std::iter::repeat_n(' ', wide));
        } else {
            out.push(character);
        }
        at += wide;
    }
    at
}

/// The texts that `<code tag:ui_code="...">` elements show, by that name. A
/// text stays until its owner closes it, whether an element shows it or not.
#[derive(Resource, Default)]
pub struct RuntimeUiCodeTexts {
    texts: HashMap<String, RuntimeUiCodeText>,
}

impl RuntimeUiCodeTexts {
    pub fn open(&mut self, name: &str, text: RuntimeUiCodeText) -> &mut RuntimeUiCodeText {
        self.texts.insert(name.to_owned(), text);
        self.texts.get_mut(name).expect("it was just put in")
    }

    pub fn close(&mut self, name: &str) {
        self.texts.remove(name);
    }

    pub fn get(&self, name: &str) -> Option<&RuntimeUiCodeText> {
        self.texts.get(name)
    }

    pub fn get_mut(&mut self, name: &str) -> Option<&mut RuntimeUiCodeText> {
        self.texts.get_mut(name)
    }

    /// Close the texts whose name is not kept.
    pub fn retain(&mut self, mut keep: impl FnMut(&str) -> bool) {
        self.texts.retain(|name, _| keep(name));
    }

    /// Do what a button or menu entry stands for, as the keys would.
    pub fn run(&mut self, name: &str, command: CodeCommand) {
        if let Some(text) = self.texts.get_mut(name) {
            text.commands.push(command);
        }
    }

    pub(super) fn waiting(&self) -> bool {
        self.texts.values().any(|text| !text.commands.is_empty())
    }

    pub(super) fn iter_mut(&mut self) -> impl Iterator<Item = (&str, &mut RuntimeUiCodeText)> {
        self.texts
            .iter_mut()
            .map(|(name, text)| (name.as_str(), text))
    }

    /// The keyboard writes into this one, or into none.
    pub(super) fn focus(&mut self, focused: Option<&str>) {
        for (name, text) in &mut self.texts {
            let now = focused == Some(name.as_str());
            if text.focused && !now && !text.compose.is_empty() {
                text.compose.clear();
                text.stamp += 1;
            }
            text.focused = now;
        }
    }
}
