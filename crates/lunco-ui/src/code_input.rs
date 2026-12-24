//! Keys, the pointer, input methods and the clipboard of `<code>` elements.

use super::code_text::{
    CodeCommand, CodeOptions, CodePosition, Move, RuntimeUiCodeText, RuntimeUiCodeTexts,
};
use super::code_view::{CodeArea, CodeContent, CodeRows, CodeView};
use super::tooltip::RuntimeUiTooltip;
use super::*;
use bevy::clipboard::{Clipboard, ClipboardRead};
use bevy::input::ButtonState;
use bevy::input::gestures::PinchGesture;
use bevy::input::keyboard::{Key, KeyboardInput};
use bevy::input_focus::{FocusedInput, InputFocus, InputFocusSystems};
use bevy::window::Ime;
use bevy_ui_widgets::ImeSystems;

/// Do what a toolbar button of a `<code>` element stands for. `command` is one of
/// `copy`, `cut`, `paste`, `select_all`, `undo`, `redo`, `find`, `find_next` and
/// `find_previous`; `id` is the element's.
#[lunco_core::Command(default, window)]
pub struct EditRuntimeUiCode {
    pub surface: String,
    pub id: String,
    pub command: String,
}

/// Select from one place of a `<code>` element's text to another, scroll there
/// and let the keyboard write there. Lines and columns count characters from 1.
#[lunco_core::Command(default, window)]
pub struct SelectRuntimeUiCode {
    pub surface: String,
    pub id: String,
    pub line: u32,
    pub column: u32,
    pub end_line: u32,
    pub end_column: u32,
}

/// Read what the `<code>` elements of a surface show: the text, the caret and
/// selection, the lines in view, the marks and the search.
#[lunco_core::Command(default, window)]
pub struct InspectRuntimeUiCode {
    pub surface: String,
}

/// A paste that the browser has not answered yet, and the text it is for.
#[derive(Resource, Default)]
pub(super) struct Pasting(Vec<(String, ClipboardRead)>);

fn copy(text: &RuntimeUiCodeText, clipboard: &mut Clipboard) -> bool {
    let selected = text.selected_text();
    if selected.is_empty() {
        return false;
    }
    match clipboard.set_text(selected) {
        Ok(()) => true,
        Err(error) => {
            warn!("[runtime-ui] the text was not copied: {error:?}");
            false
        }
    }
}

/// The query of a search takes what is pasted while it is typed.
fn paste(text: &mut RuntimeUiCodeText, pasted: &str) {
    if text.search.as_ref().is_some_and(|search| search.typing) {
        let line = pasted.lines().next().unwrap_or_default().to_owned();
        text.search_for(|query| *query += &line);
    } else {
        text.paste(pasted);
    }
}

fn perform(
    name: &str,
    text: &mut RuntimeUiCodeText,
    command: CodeCommand,
    clipboard: &mut Clipboard,
    pasting: &mut Pasting,
) {
    match command {
        CodeCommand::Copy => {
            copy(text, clipboard);
        }
        // What could not be copied is not taken away.
        CodeCommand::Cut => {
            if copy(text, clipboard) {
                text.delete(Move::Left);
            }
        }
        CodeCommand::Paste => pasting.0.push((name.to_owned(), clipboard.fetch_text())),
        CodeCommand::SelectAll => text.select_all(),
        CodeCommand::Undo => text.step(true),
        CodeCommand::Redo => text.step(false),
        CodeCommand::Find => text.open_search(),
        CodeCommand::FindNext => text.find(false, false),
        CodeCommand::FindPrevious => text.find(true, false),
    }
}

/// Do what owners and toolbars asked for, and put in what was pasted.
pub(super) fn run_commands(
    mut texts: ResMut<RuntimeUiCodeTexts>,
    mut clipboard: ResMut<Clipboard>,
    mut pasting: ResMut<Pasting>,
) {
    if texts.waiting() {
        for (name, text) in texts.iter_mut() {
            for command in std::mem::take(&mut text.commands) {
                perform(name, text, command, &mut clipboard, &mut pasting);
            }
        }
    }
    if pasting.0.is_empty() {
        return;
    }
    pasting.0.retain_mut(|(name, read)| {
        let Some(result) = read.poll_result() else {
            return matches!(read, ClipboardRead::Pending(_));
        };
        match (result, texts.get_mut(name)) {
            (Ok(pasted), Some(text)) => paste(text, &pasted),
            (Err(error), _) => warn!("[runtime-ui] nothing was pasted: {error:?}"),
            _ => {}
        }
        false
    });
}

/// The letter of a shortcut, by the character where the keyboard has Latin
/// ones and else by the place of the key.
fn letter(input: &KeyboardInput) -> Option<char> {
    match &input.logical_key {
        Key::Character(text) if text.is_ascii() => {
            text.chars().next().map(|c| c.to_ascii_lowercase())
        }
        _ => Some(match input.key_code {
            KeyCode::KeyA => 'a',
            KeyCode::KeyC => 'c',
            KeyCode::KeyF => 'f',
            KeyCode::KeyV => 'v',
            KeyCode::KeyX => 'x',
            KeyCode::KeyY => 'y',
            KeyCode::KeyZ => 'z',
            KeyCode::Equal | KeyCode::NumpadAdd => '=',
            KeyCode::Minus | KeyCode::NumpadSubtract => '-',
            KeyCode::Digit0 | KeyCode::Numpad0 => '0',
            _ => return None,
        }),
    }
}

/// A shortcut with a command modifier that belongs to a focused editor and not
/// to the application's menus.
pub(super) fn takes_shortcut(key: egui::Key) -> bool {
    use egui::Key;
    matches!(
        key,
        Key::A
            | Key::C
            | Key::F
            | Key::V
            | Key::X
            | Key::Y
            | Key::Z
            | Key::Equals
            | Key::Plus
            | Key::Minus
            | Key::Num0
            | Key::Enter
            | Key::Backspace
            | Key::Delete
            | Key::Home
            | Key::End
            | Key::ArrowLeft
            | Key::ArrowRight
            | Key::ArrowUp
            | Key::ArrowDown
    )
}

#[allow(clippy::too_many_arguments)]
fn press_key(
    mut event: On<FocusedInput<KeyboardInput>>,
    views: Query<(&CodeView, &Tags)>,
    mut texts: ResMut<RuntimeUiCodeTexts>,
    mut clipboard: ResMut<Clipboard>,
    mut pasting: ResMut<Pasting>,
    mut focus: ResMut<InputFocus>,
    held: Res<ButtonInput<KeyCode>>,
    mut writer: controls::FieldWriter,
) {
    let element = event.focused_entity;
    let Ok((view, tags)) = views.get(element) else {
        return;
    };
    let Some(text) = texts.get_mut(&view.name) else {
        return;
    };
    if event.input.state != ButtonState::Pressed {
        return;
    }
    // All keys belong to the input method while it composes.
    if !text.compose.is_empty() {
        event.propagate(false);
        return;
    }
    let any = |keys: [KeyCode; 2]| held.any_pressed(keys);
    let command = any([KeyCode::ControlLeft, KeyCode::ControlRight])
        || any([KeyCode::SuperLeft, KeyCode::SuperRight]);
    let shift = any([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    let alt = any([KeyCode::AltLeft, KeyCode::AltRight]);
    let typed = event.input.text.as_ref();
    let typed = typed.filter(|text| !text.is_empty() && !text.chars().any(char::is_control));
    // AltGr reports Control and Alt, and types a character.
    let typed = typed.filter(|_| command == alt).cloned();

    let searching = text.search.as_ref().is_some_and(|search| search.typing);
    let key = &event.input.logical_key;
    let mut done = true;
    if searching && !command {
        let handled = match (key, &typed) {
            (Key::Escape, _) => {
                text.search = None;
                text.touched();
                true
            }
            (Key::Enter, _) => {
                text.find(shift, false);
                true
            }
            (Key::Backspace, _) => {
                text.search_for(|query| {
                    query.pop();
                });
                true
            }
            (_, Some(typed)) => {
                text.search_for(|query| *query += typed);
                true
            }
            _ => false,
        };
        if handled {
            event.propagate(false);
            return;
        }
    }
    let page = view.page() as isize;
    let moved = match key {
        Key::ArrowLeft if command => Some(Move::WordLeft),
        Key::ArrowRight if command => Some(Move::WordRight),
        Key::ArrowLeft => Some(Move::Left),
        Key::ArrowRight => Some(Move::Right),
        Key::ArrowUp => Some(Move::Rows(-1)),
        Key::ArrowDown => Some(Move::Rows(1)),
        Key::PageUp => Some(Move::Rows(-page)),
        Key::PageDown => Some(Move::Rows(page)),
        Key::Home if command => Some(Move::Start),
        Key::End if command => Some(Move::End),
        Key::Home => Some(Move::RowStart),
        Key::End => Some(Move::RowEnd),
        _ => None,
    };
    if let Some(moved) = moved {
        if let Some(search) = &mut text.search {
            search.typing = false;
        }
        text.move_caret(moved, shift);
        event.propagate(false);
        return;
    }
    let mut run = |text: &mut RuntimeUiCodeText, what| {
        perform(&view.name, text, what, &mut clipboard, &mut pasting);
    };
    match key {
        Key::Copy => run(text, CodeCommand::Copy),
        Key::Cut => run(text, CodeCommand::Cut),
        Key::Paste => run(text, CodeCommand::Paste),
        Key::Enter if command => {
            done = tags.tags().contains_key("ui_action");
            if done {
                let source = text.text();
                writer.report(element, "text", HookValue::str(source));
            }
        }
        Key::Enter => text.new_line(),
        Key::Backspace if command => text.delete(Move::WordLeft),
        Key::Backspace => text.delete(Move::Left),
        Key::Delete if command => text.delete(Move::WordRight),
        Key::Delete => text.delete(Move::Right),
        // A text that is only read lets the keyboard go on.
        Key::Tab if command || text.options().read_only => done = false,
        Key::Tab => text.indent(shift),
        Key::F3 => run(
            text,
            if shift {
                CodeCommand::FindPrevious
            } else {
                CodeCommand::FindNext
            },
        ),
        Key::Escape if text.search.is_some() => {
            text.search = None;
            text.touched();
        }
        Key::Escape => {
            focus.clear();
            done = false;
        }
        _ if typed.is_some() => text.insert(typed.as_deref().unwrap_or_default()),
        _ if command => match letter(&event.input) {
            Some('a') => run(text, CodeCommand::SelectAll),
            Some('c') => run(text, CodeCommand::Copy),
            Some('x') => run(text, CodeCommand::Cut),
            Some('v') => run(text, CodeCommand::Paste),
            Some('z') if shift => run(text, CodeCommand::Redo),
            Some('z') => run(text, CodeCommand::Undo),
            Some('y') => run(text, CodeCommand::Redo),
            Some('f') => run(text, CodeCommand::Find),
            Some('=' | '+') => zoom(text, 1.1),
            Some('-') => zoom(text, 1.0 / 1.1),
            Some('0') => zoom(text, 0.0),
            _ => done = false,
        },
        _ => done = false,
    }
    if done {
        event.propagate(false);
    }
}

/// Make the text larger or smaller; 0 gives its natural size.
fn zoom(text: &mut RuntimeUiCodeText, by: f64) {
    let [least, most] = CodeOptions::SCALES;
    let mut options = text.options().clone();
    options.scale = if by == 0.0 {
        1.0
    } else {
        (options.scale * by).clamp(least, most)
    };
    text.set_options(options);
}

/// The wheel with Control held changes the size of the text.
fn turn_wheel(
    mut event: On<PointerScroll>,
    contents: Query<&CodeContent>,
    views: Query<&CodeView>,
    mut texts: ResMut<RuntimeUiCodeTexts>,
    held: Res<ButtonInput<KeyCode>>,
) {
    if !held.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]) || event.y == 0.0 {
        return;
    }
    if let Ok(CodeContent(element)) = contents.get(event.entity)
        && let Ok(view) = views.get(*element)
        && let Some(text) = texts.get_mut(&view.name)
    {
        event.propagate(false);
        zoom(text, if event.y > 0.0 { 1.1 } else { 1.0 / 1.1 });
    }
}

/// Two fingers change the size of the text that is written in.
fn pinch(mut events: MessageReader<PinchGesture>, mut texts: ResMut<RuntimeUiCodeTexts>) {
    for event in events.read() {
        let by = f64::from(event.0).exp();
        let mut focused = texts.iter_mut().filter(|(_, text)| text.focused);
        if by.is_finite()
            && let Some((_, text)) = focused.next()
        {
            zoom(text, by);
        }
    }
}

/// Text from an input method, and whether one can write at all.
fn read_ime(
    mut events: MessageReader<Ime>,
    focus: Res<InputFocus>,
    views: Query<&CodeView>,
    mut texts: ResMut<RuntimeUiCodeTexts>,
    mut windows: Query<&mut Window, With<PrimaryWindow>>,
) {
    let view = focus.get().and_then(|focused| views.get(focused).ok());
    let text = view.and_then(|view| texts.get_mut(&view.name));
    let Some(text) = text.filter(|text| !text.options().read_only) else {
        events.clear();
        return;
    };
    if let Ok(mut window) = windows.single_mut() {
        window.ime_enabled = true;
    }
    for event in events.read() {
        write_ime(text, event);
    }
}

fn write_ime(text: &mut RuntimeUiCodeText, event: &Ime) {
    match event {
        Ime::Preedit { value, .. } => {
            if text.compose != *value {
                text.compose.clone_from(value);
                text.touched();
            }
        }
        Ime::Commit { value, .. } => {
            text.compose.clear();
            if text.search.as_ref().is_some_and(|search| search.typing) {
                text.search_for(|query| *query += value);
            } else {
                text.insert(value);
            }
        }
        Ime::Enabled { .. } | Ime::Disabled { .. } => {
            if !text.compose.is_empty() {
                text.compose.clear();
                text.touched();
            }
        }
    }
}

fn press(
    event: On<PointerPress>,
    areas: Query<&CodeArea>,
    mut views: Query<&mut CodeView>,
    mut texts: ResMut<RuntimeUiCodeTexts>,
    rows: CodeRows,
    held: Res<ButtonInput<KeyCode>>,
    ui_scale: Res<UiScale>,
) {
    if event.button != PointerButton::Primary {
        return;
    }
    let Ok(CodeArea(element)) = areas.get(event.entity) else {
        return;
    };
    let Ok(mut view) = views.get_mut(*element) else {
        return;
    };
    let Some(text) = texts.get_mut(&view.name) else {
        return;
    };
    let point = event.pointer.position;
    let Some(at) = rows.hit(&view, text, point, ui_scale.0) else {
        return;
    };
    if let Some(search) = &mut text.search {
        search.typing = false;
    }
    view.dragging = None;
    match event.count {
        2 => text.select_word(at),
        count if count > 2 => text.select_line(at.line),
        _ => {
            let shift = held.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
            text.set_caret(at, shift);
            view.dragging = Some(point);
        }
    }
}

fn move_pointer(
    event: On<PointerMove>,
    areas: Query<&CodeArea>,
    mut views: Query<&mut CodeView>,
    texts: Res<RuntimeUiCodeTexts>,
    rows: CodeRows,
    mut hints: Query<(&mut Node, &mut Tags)>,
    mut tooltip: ResMut<RuntimeUiTooltip>,
    ui_scale: Res<UiScale>,
    time: Res<Time<Real>>,
) {
    let Ok(CodeArea(element)) = areas.get(event.entity) else {
        return;
    };
    let Ok(mut view) = views.get_mut(*element) else {
        return;
    };
    let Some(text) = texts.get(&view.name) else {
        return;
    };
    if text.marks().is_empty() && view.hinted.is_none() {
        return;
    }
    let at = rows.hit(&view, text, event.pointer.position, ui_scale.0);
    let line = at.map(|at| at.line);
    let line = line.filter(|line| text.marks().iter().any(|mark| mark.line == *line));
    if view.hinted == line {
        return;
    }
    view.hinted = line;
    tooltip.hover(view.hint, line.map(|_| time.elapsed()));
    let Ok((mut node, mut tags)) = hints.get_mut(view.hint) else {
        return;
    };
    let messages = text.marks().iter().filter(|mark| Some(mark.line) == line);
    let messages = messages.map(|mark| mark.message.as_str());
    tags.insert(
        "ui_tooltip".to_owned(),
        messages.collect::<Vec<_>>().join("\n"),
    );
    if let Some(line) = line {
        let area = view.line_area(text, line);
        (node.left, node.top) = (px(area.min.x), px(area.min.y));
        node.height = px(area.height());
    }
}

fn leave(
    event: On<PointerOut>,
    areas: Query<&CodeArea>,
    mut views: Query<&mut CodeView>,
    mut tooltip: ResMut<RuntimeUiTooltip>,
) {
    if let Ok(CodeArea(element)) = areas.get(event.entity)
        && let Ok(mut view) = views.get_mut(*element)
        && view.hinted.take().is_some()
    {
        tooltip.hover(view.hint, None);
    }
}

fn pull(event: On<PointerDrag>, areas: Query<&CodeArea>, mut views: Query<&mut CodeView>) {
    if event.button == PointerButton::Primary
        && let Ok(CodeArea(element)) = areas.get(event.entity)
        && let Ok(mut view) = views.get_mut(*element)
        && view.dragging.is_some()
    {
        view.dragging = Some(event.pointer.position);
    }
}

/// Select to the pointer, in every frame: a pointer beyond the edge scrolls.
pub(super) fn drag(
    mut views: Query<&mut CodeView>,
    mut texts: ResMut<RuntimeUiCodeTexts>,
    rows: CodeRows,
    buttons: Res<ButtonInput<MouseButton>>,
    ui_scale: Res<UiScale>,
) {
    for mut view in &mut views {
        let Some(point) = view.dragging else {
            continue;
        };
        if !buttons.pressed(MouseButton::Left) {
            view.dragging = None;
            continue;
        }
        if let Some(text) = texts.get_mut(&view.name)
            && let Some(at) = rows.hit(&view, text, point, ui_scale.0)
            && at != text.caret()
        {
            text.set_caret(at, true);
        }
    }
}

/// The text of one `<code>` element.
#[derive(bevy::ecs::system::SystemParam)]
struct CodeElements<'w, 's> {
    views: Query<'w, 's, (Entity, &'static CodeView, Option<&'static UiId>)>,
    roots: Query<'w, 's, (Entity, &'static RuntimeUiSurface)>,
    parents: Query<'w, 's, &'static ChildOf>,
}

impl CodeElements<'_, '_> {
    /// Each with its surface and its id.
    fn all(&self) -> impl Iterator<Item = (&str, &str, &CodeView)> {
        self.views.iter().filter_map(|(entity, view, id)| {
            let root = runtime_ui_surface_ancestor(entity, &self.roots, &self.parents)?;
            let (_, surface) = self.roots.get(root).ok()?;
            let id = id.map_or("", |id| id.id().as_str());
            Some((surface.layout_id.as_str(), id, view))
        })
    }

    fn name(&self, surface: &str, id: &str) -> Result<String, String> {
        let mut all = self.all();
        let found = all.find(|(on, named, _)| *on == surface && *named == id);
        found
            .map(|(_, _, view)| view.name.clone())
            .ok_or_else(|| format!("not-found: surface `{surface}` shows no <code> element `{id}`"))
    }
}

fn text_of<'a>(
    texts: &'a mut RuntimeUiCodeTexts,
    name: &str,
) -> Result<&'a mut RuntimeUiCodeText, String> {
    texts
        .get_mut(name)
        .ok_or_else(|| format!("not-found: no text `{name}` is open"))
}

#[lunco_core::on_command(EditRuntimeUiCode)]
fn on_edit_runtime_ui_code(
    trigger: On<EditRuntimeUiCode>,
    elements: CodeElements,
    mut texts: ResMut<RuntimeUiCodeTexts>,
) -> Result<Ack, String> {
    let request = trigger.event();
    let known = CodeCommand::ALL.iter();
    let known = known.clone().find(|(name, _)| *name == request.command);
    let Some((_, command)) = known else {
        let names = CodeCommand::ALL.map(|(name, _)| name).join(", ");
        return Err(format!("`{}` is none of {names}", request.command));
    };
    let name = elements.name(&request.surface, &request.id)?;
    let text = text_of(&mut texts, &name)?;
    text.commands.push(*command);
    // A button of a toolbar gives the keyboard back.
    text.request_focus();
    Ok(Ack::new(OpId::new()))
}

#[lunco_core::on_command(SelectRuntimeUiCode)]
fn on_select_runtime_ui_code(
    trigger: On<SelectRuntimeUiCode>,
    elements: CodeElements,
    mut texts: ResMut<RuntimeUiCodeTexts>,
) -> Result<Ack, String> {
    let request = trigger.event();
    let name = elements.name(&request.surface, &request.id)?;
    let text = text_of(&mut texts, &name)?;
    text.request_focus();
    let from = text.place(request.line, request.column);
    let to = match request.end_line {
        0 => from,
        line => text.place(line, request.end_column),
    };
    text.select(from, to);
    Ok(Ack::new(OpId::new()))
}

fn place_value(at: CodePosition, text: &RuntimeUiCodeText) -> HookValue {
    let column = text.line(at.line)[..at.byte].chars().count() + 1;
    HookValue::Array(vec![
        HookValue::UInt(at.line as u64 + 1),
        HookValue::UInt(column as u64),
    ])
}

#[lunco_core::on_command(InspectRuntimeUiCode)]
fn on_inspect_runtime_ui_code(
    trigger: On<InspectRuntimeUiCode>,
    elements: CodeElements,
    texts: Res<RuntimeUiCodeTexts>,
    rows: CodeRows,
    ui_scale: Res<UiScale>,
) -> Result<Ack, String> {
    let wanted = &trigger.event().surface;
    let mut out = Vec::new();
    for (surface, id, view) in elements.all() {
        if !wanted.is_empty() && surface != wanted {
            continue;
        }
        let Some(text) = texts.get(&view.name) else {
            continue;
        };
        let caret = rows.window_place(view, text, text.caret(), ui_scale.0);
        let selection = text.selection();
        let marks = text.marks().iter().map(|mark| {
            HookValue::map([
                ("line", HookValue::UInt(mark.line as u64 + 1)),
                ("message", HookValue::str(mark.message.clone())),
            ])
        });
        let (found, count) = text.found();
        out.push(HookValue::map([
            ("surface", HookValue::str(surface)),
            ("id", HookValue::str(id)),
            ("name", HookValue::str(view.name.clone())),
            ("text", HookValue::str(text.text())),
            ("read_only", HookValue::Bool(text.options().read_only)),
            ("focused", HookValue::Bool(text.focused())),
            ("caret", place_value(text.caret(), text)),
            (
                "selection",
                HookValue::Array(vec![
                    place_value(selection.start, text),
                    place_value(selection.end, text),
                ]),
            ),
            // The middle of the caret, in window units.
            (
                "caret_at",
                caret.map_or(HookValue::Unit, |at| {
                    HookValue::Array(vec![
                        HookValue::Float(f64::from(at.x)),
                        HookValue::Float(f64::from(at.y)),
                    ])
                }),
            ),
            (
                "rows",
                HookValue::Array(view.shown().into_iter().map(HookValue::str).collect()),
            ),
            ("marks", HookValue::Array(marks.collect())),
            (
                "search",
                text.search.as_ref().map_or(HookValue::Unit, |search| {
                    HookValue::map([
                        ("query", HookValue::str(search.query.clone())),
                        ("current", HookValue::UInt(found as u64)),
                        ("count", HookValue::UInt(count as u64)),
                    ])
                }),
            ),
        ]));
    }
    Ok(Ack::with_data(
        OpId::new(),
        HookValue::map([("editors", HookValue::Array(out))]),
    ))
}

lunco_core::register_commands!(
    on_edit_runtime_ui_code,
    on_select_runtime_ui_code,
    on_inspect_runtime_ui_code,
);

pub(super) fn install(app: &mut App) {
    register_all_commands(app);
    app.init_resource::<Clipboard>()
        .init_resource::<Pasting>()
        .add_observer(press_key)
        .add_observer(press)
        .add_observer(pull)
        .add_observer(move_pointer)
        .add_observer(leave)
        .add_observer(turn_wheel)
        .add_systems(Update, pinch)
        .add_systems(
            PreUpdate,
            // Bevy turns input methods off when none of its fields is focused.
            read_ime
                .after(ImeSystems::ToggleWindowIMEInput)
                .after(InputFocusSystems::Dispatch),
        );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_input_method_writes_what_it_commits() {
        let window = Entity::PLACEHOLDER;
        let preedit = |value: &str| Ime::Preedit {
            window,
            value: value.into(),
            cursor: None,
        };
        let commit = |value: &str| Ime::Commit {
            window,
            value: value.into(),
        };
        let mut text = RuntimeUiCodeText::new("ab", CodeOptions::default());
        let after_a = CodePosition { line: 0, byte: 1 };
        text.select(after_a, after_a);

        write_ime(&mut text, &preedit("に"));
        assert_eq!((text.text().as_str(), text.compose.as_str()), ("ab", "に"));
        write_ime(&mut text, &commit("日本"));
        assert_eq!(
            (text.text().as_str(), text.compose.as_str()),
            ("a日本b", "")
        );

        // Leaving the input method drops what it had not committed.
        write_ime(&mut text, &preedit("x"));
        write_ime(&mut text, &Ime::Disabled { window });
        assert_eq!(
            (text.text().as_str(), text.compose.as_str()),
            ("a日本b", "")
        );

        // While the search takes the typing, so does the input method.
        text.search_for(|query| query.clear());
        write_ime(&mut text, &commit("本"));
        assert_eq!(text.text(), "a日本b");
        assert_eq!(text.found().1, 1);
    }
}
