use super::code_language::{CodeColor, CodeLanguage, LineStart};
use super::code_text::*;

fn at(line: usize, byte: usize) -> CodePosition {
    CodePosition::new(line, byte)
}

fn text(source: &str) -> RuntimeUiCodeText {
    let mut text = RuntimeUiCodeText::new(source, CodeOptions::default());
    text.lay_out(80);
    text
}

fn type_in(text: &mut RuntimeUiCodeText, typed: &str) {
    for character in typed.chars() {
        text.insert(character.encode_utf8(&mut [0; 4]));
        text.lay_out(80);
    }
}

#[test]
fn typing_is_undone_in_one_go_and_put_back() {
    let mut code = text("model A\nend A;\n");
    code.set_caret(at(0, 7), false);
    type_in(&mut code, " // né");
    code.set_caret(at(1, 0), false);
    type_in(&mut code, "x");
    assert_eq!(code.text(), "model A // né\nxend A;\n");
    code.step(true);
    assert_eq!(code.text(), "model A // né\nend A;\n");
    code.step(true);
    assert_eq!(code.text(), "model A\nend A;\n");
    assert_eq!(code.caret(), at(0, 7));
    code.step(true);
    code.step(false);
    code.step(false);
    assert_eq!(code.text(), "model A // né\nxend A;\n");
    // A new edit ends what could be put back.
    code.step(true);
    type_in(&mut code, "y");
    code.step(false);
    assert_eq!(code.text(), "model A // né\nyend A;\n");
}

#[test]
fn a_selection_over_lines_is_replaced_and_deleted() {
    let mut code = text("one\ntwo\nthree");
    code.set_caret(at(0, 1), false);
    code.move_caret(Move::Rows(2), true);
    assert_eq!(code.selected_text(), "ne\ntwo\nt");
    type_in(&mut code, "_");
    assert_eq!(code.text(), "o_hree");
    code.step(true);
    assert_eq!(code.selected_text(), "ne\ntwo\nt", "undo selects it again");
    code.delete(Move::Left);
    assert_eq!(code.text(), "ohree");
}

#[test]
fn characters_and_words_are_deleted_whole() {
    let mut code = text("a née e\u{301}");
    code.move_caret(Move::End, false);
    code.delete(Move::Left);
    assert_eq!(code.text(), "a née ");
    code.delete(Move::WordLeft);
    assert_eq!(code.text(), "a ");
    code.delete(Move::Right);
    assert_eq!(code.text(), "a ");
    code.set_caret(at(0, 0), false);
    code.delete(Move::WordRight);
    assert_eq!(code.text(), " ");
}

#[test]
fn line_ends_of_a_file_are_kept() {
    let mut code = text("a\r\n  b\r\n");
    assert_eq!(code.line(0), "a");
    code.set_caret(at(1, 9), false);
    assert_eq!(code.caret(), at(1, 3));
    code.new_line();
    type_in(&mut code, "c");
    assert_eq!(code.text(), "a\r\n  b\r\n  c\r\n");
    code.paste("1\n2");
    assert_eq!(code.text(), "a\r\n  b\r\n  c1\r\n2\r\n");
    code.set_caret(at(1, 0), false);
    code.delete(Move::Left);
    assert_eq!(code.text(), "a  b\r\n  c1\r\n2\r\n");
}

#[test]
fn a_text_changed_elsewhere_keeps_the_caret_and_can_be_undone() {
    let mut code = text("a = 1;\nb = 2;\nc = 3;");
    code.set_marks(vec![CodeMark {
        line: 2,
        kind: CodeMarkKind::Error,
        message: "unknown".into(),
    }]);
    code.set_caret(at(2, 4), false);
    let revision = code.revision();
    code.set_text("a = 1;\nb = 22;\nd = 0;\nc = 3;");
    assert_eq!(code.caret(), at(3, 4));
    assert_eq!(code.marks()[0].line, 3);
    assert!(code.revision() > revision);
    code.set_text("a = 1;\nb = 22;\nd = 0;\nc = 3;");
    assert_eq!(code.revision(), revision + 1, "nothing changed");
    code.step(true);
    assert_eq!(code.text(), "a = 1;\nb = 2;\nc = 3;");
    code.set_text("né");
    code.set_text("nè");
    assert_eq!(code.text(), "nè");
    assert_eq!(code.offset_of(at(0, 3)), 3);
    assert_eq!(code.position_at(99), at(0, 3));
}

#[test]
fn lines_are_indented_together() {
    let mut code = text("a\n\n  b\nc");
    code.set_caret(at(0, 1), false);
    code.set_caret(at(3, 0), true);
    code.indent(false);
    assert_eq!(code.text(), "  a\n\n    b\nc");
    assert_eq!(code.selection(), at(0, 3)..at(3, 0));
    code.indent(true);
    code.indent(true);
    assert_eq!(code.text(), "a\n\nb\nc");
    code.step(true);
    assert_eq!(code.text(), "a\n\n  b\nc");
    code.set_caret(at(0, 1), false);
    code.indent(false);
    assert_eq!(code.line(0), "a ", "to the next stop");
}

#[test]
fn long_lines_are_broken_between_words() {
    let options = CodeOptions {
        wrap: true,
        ..Default::default()
    };
    let mut code = RuntimeUiCodeText::new("alpha beta gamma\nshort\nabcdefghijklmnop", options);
    code.lay_out(12);
    let rows = (0..code.row_count()).map(|row| {
        let (line, range) = code.row(row);
        code.line(line)[range].to_owned()
    });
    let rows = rows.collect::<Vec<_>>();
    assert_eq!(
        rows,
        ["alpha beta ", "gamma", "short", "abcdefghijkl", "mnop"]
    );
    code.set_caret(at(0, 2), false);
    code.move_caret(Move::Rows(1), false);
    assert_eq!(code.caret(), at(0, 13));
    code.move_caret(Move::RowEnd, false);
    code.move_caret(Move::Rows(2), false);
    assert_eq!(code.caret(), at(2, 5));
    code.move_caret(Move::RowEnd, false);
    assert_eq!(code.caret(), at(2, 11), "it stays in its row");
    assert_eq!(code.row_of(at(2, 12)), 4);
}

#[test]
fn moves_up_and_down_keep_the_column() {
    let mut code = text("long line\nab\n\tlong line");
    code.set_caret(at(0, 7), false);
    code.move_caret(Move::Rows(1), false);
    assert_eq!(code.caret(), at(1, 2));
    code.move_caret(Move::Rows(1), false);
    assert_eq!(code.caret(), at(2, 4), "a tab is four columns");
    code.move_caret(Move::RowStart, false);
    assert_eq!(code.caret(), at(2, 1));
    code.move_caret(Move::RowStart, false);
    assert_eq!(code.caret(), at(2, 0));
    code.move_caret(Move::Rows(-9), false);
    assert_eq!(code.caret(), at(0, 0));
}

#[test]
fn the_query_is_found_around_the_end() {
    let mut code = text("Tank tank\nx\ntank");
    code.set_caret(at(0, 5), false);
    code.open_search();
    code.search_for(|query| query.push_str("tank"));
    assert_eq!(
        (code.selection(), code.found()),
        (at(0, 5)..at(0, 9), (2, 3))
    );
    code.find(false, false);
    code.find(false, false);
    assert_eq!(code.found(), (1, 3));
    code.find(true, false);
    assert_eq!(code.found(), (3, 3));
    code.search_for(|query| *query = "Tank".into());
    assert_eq!(code.found(), (1, 1), "a capital finds only capitals");
    code.search_for(|query| *query = "none".into());
    assert_eq!(code.found(), (0, 0));
}

#[test]
fn a_read_only_text_is_not_changed() {
    let options = CodeOptions {
        read_only: true,
        ..Default::default()
    };
    let mut code = RuntimeUiCodeText::new("a\nb", options);
    code.lay_out(80);
    code.select_all();
    code.insert("x");
    code.delete(Move::Left);
    code.indent(true);
    code.new_line();
    code.paste("x");
    assert_eq!(
        (code.text().as_str(), code.selected_text().as_str()),
        ("a\nb", "a\nb")
    );
}

#[test]
fn what_lines_start_inside_of_follows_the_edits() {
    static LANGUAGE: CodeLanguage = CodeLanguage {
        words: &[(CodeColor::Structure, &["model"])],
        line_comment: "//",
        block_comment: Some(("/*", "*/")),
        quotes: &[('"', true)],
    };
    let options = CodeOptions {
        language: Some(&LANGUAGE),
        ..Default::default()
    };
    let mut code = RuntimeUiCodeText::new("a\nb\n*/ c\nd", options);
    code.lay_out(80);
    code.set_caret(at(0, 1), false);
    code.insert(" /*\nx");
    let starts = |code: &RuntimeUiCodeText| {
        (0..code.line_count())
            .map(|line| code.line_start(line))
            .collect::<Vec<_>>()
    };
    use LineStart::{Code, Comment};
    assert_eq!(starts(&code), [Code, Comment, Comment, Comment, Code]);
    code.step(true);
    assert_eq!(starts(&code), [Code; 4]);
}

#[test]
fn tabs_are_shown_as_spaces() {
    let shown = Shown::new("a\tb");
    let mut out = String::new();
    assert_eq!(show_tabs("a\tb", 0, &mut out), 5);
    assert_eq!(out, "a   b");
    assert_eq!([0, 1, 2, 3].map(|byte| shown.byte(byte)), [0, 1, 4, 5]);
    assert_eq!(
        [0, 1, 2, 3, 4, 5].map(|byte| shown.source(byte)),
        [0, 1, 1, 2, 2, 3]
    );
}

#[test]
fn typing_replaces_the_query_a_search_starts_with() {
    let mut code = text("one two one");
    code.select(at(0, 0), at(0, 3));
    code.open_search();
    assert_eq!(code.found(), (1, 2));
    code.search_for(|query| query.push('t'));
    code.search_for(|query| query.push('w'));
    let search = code.search.as_ref().map(|search| search.query.as_str());
    assert_eq!((search, code.found()), (Some("tw"), (1, 1)));
}
