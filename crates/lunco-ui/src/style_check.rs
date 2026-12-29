//! Style variables a stylesheet reads but nothing defines.
//!
//! Flair resolves `var(--name)` on each element as it applies a rule, and only
//! logs a name it does not find. This check reads the stylesheets of the
//! manifest's surfaces as text, with the files they import, and reports each
//! such name as a `style-variable-unknown` diagnostic of the surface.
//!
//! A name is defined by the theme, by a `--name:` declaration in the
//! stylesheet or a file it imports, or, for `--ui-<name>`, by a value the
//! manifest admits to CSS: a `css` binding or a `css` row field.

use super::*;
use bevy::asset::AssetEvent;
use bevy::ecs::message::{MessageCursor, Messages};
use lunco_assets_runtime::TextAsset;

/// What one stylesheet says about variables.
#[derive(Debug, Default, PartialEq)]
struct StyleText {
    uses: Vec<String>,
    defines: Vec<String>,
    imports: Vec<String>,
}

struct StyleFile {
    handle: Handle<TextAsset>,
    /// `None` until the file is read; a file that cannot be read stays so, and
    /// its surface reports that failure instead.
    text: Option<StyleText>,
}

/// The stylesheets read for the check, by asset path.
#[derive(Resource, Default)]
pub(crate) struct StyleVariableCheck {
    files: HashMap<String, StyleFile>,
    manifest: Option<u64>,
    /// A file is not read yet.
    waiting: bool,
}

fn name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '-' || c == '_'
}

fn leading_name(text: &str) -> &str {
    &text[..text.find(|c| !name_char(c)).unwrap_or(text.len())]
}

fn read_style(text: &str) -> StyleText {
    let mut plain = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("/*") {
        plain.push_str(&rest[..start]);
        rest = rest[start..]
            .find("*/")
            .map_or("", |end| &rest[start + end + 2..]);
    }
    plain.push_str(rest);
    let mut read = StyleText::default();
    for (at, _) in plain.match_indices("var(") {
        if let Some(name) = plain[at + 4..].trim_start().strip_prefix("--") {
            let name = leading_name(name);
            if !read.uses.iter().any(|used| used == name) {
                read.uses.push(name.to_owned());
            }
        }
    }
    for (at, _) in plain.match_indices("--") {
        let declared = plain[..at]
            .chars()
            .next_back()
            .is_none_or(|before| before == '{' || before == ';' || before.is_whitespace());
        let name = leading_name(&plain[at + 2..]);
        if declared && plain[at + 2 + name.len()..].trim_start().starts_with(':') {
            read.defines.push(name.to_owned());
        }
    }
    for (at, _) in plain.match_indices("@import") {
        let target = plain[at + 7..].trim_start();
        let target = target.strip_prefix("url(").unwrap_or(target).trim_start();
        if let Some(quote) = target.chars().next().filter(|c| *c == '"' || *c == '\'')
            && let Some(end) = target[1..].find(quote)
        {
            read.imports.push(target[1..1 + end].to_owned());
        }
    }
    read
}

/// The asset path of `import` as `file` names it.
fn imported(file: &str, import: &str) -> Option<String> {
    let file = bevy::asset::AssetPath::parse(file);
    let import = bevy::asset::AssetPath::try_parse(import).ok()?;
    let resolved = match file.parent() {
        Some(parent) => parent.resolve(&import),
        None => bevy::asset::AssetPath::parse("").resolve(&import),
    };
    // One file has one name, whatever separates folders here.
    Some(resolved.to_string().replace('\\', "/"))
}

impl StyleVariableCheck {
    fn open(&mut self, server: &AssetServer, path: String) {
        self.files.entry(path).or_insert_with_key(|path| StyleFile {
            handle: server.load::<TextAsset>(path.clone()),
            text: None,
        });
    }

    /// Read every loaded file that is not read yet, and open what it imports.
    fn read(&mut self, server: &AssetServer, texts: &Assets<TextAsset>) -> bool {
        let mut any = false;
        loop {
            let mut imports = Vec::new();
            for (path, file) in &mut self.files {
                if file.text.is_none()
                    && let Some(text) = texts.get(&file.handle)
                {
                    let read = read_style(&text.text);
                    imports.extend(read.imports.iter().filter_map(|to| imported(path, to)));
                    file.text = Some(read);
                    any = true;
                }
            }
            if imports.is_empty() {
                break;
            }
            for path in imports {
                self.open(server, path);
            }
        }
        self.waiting = self
            .files
            .values()
            .any(|file| file.text.is_none() && !server.load_state(&file.handle).is_failed());
        any
    }

    /// `root` and the files it imports, or `None` while one is not read.
    fn reach(&self, root: &str) -> Option<Vec<(&str, &StyleText)>> {
        let mut found: Vec<(&str, &StyleText)> = Vec::new();
        let mut open = vec![root.to_owned()];
        while let Some(path) = open.pop() {
            if found.iter().any(|(known, _)| *known == path) {
                continue;
            }
            let (path, file) = self.files.get_key_value(&path)?;
            let text = file.text.as_ref()?;
            open.extend(text.imports.iter().filter_map(|to| imported(path, to)));
            found.push((path, text));
        }
        Some(found)
    }
}

/// The stylesheets of each surface and of its pages.
fn surface_stylesheets<'a>(
    surfaces: impl Iterator<Item = &'a RuntimeUiSurfaceDefinition>,
) -> Vec<(&'a str, String)> {
    let path = |stylesheet: &str| {
        lunco_assets_core::asset_path::load_asset_path(stylesheet, None, None, None)
            .ok()
            .map(|path| path.to_string())
    };
    let mut sheets = Vec::new();
    for surface in surfaces {
        let pages = surface
            .workspace
            .iter()
            .flat_map(|workspace| &workspace.pages);
        let own = std::iter::once(&surface.stylesheet);
        for stylesheet in own.chain(pages.map(|page| &page.stylesheet)) {
            if let Some(path) = path(stylesheet) {
                sheets.push((surface.id.as_str(), path));
            }
        }
    }
    sheets
}

/// Report the style variables that the surfaces' stylesheets read and nothing
/// defines, when the manifest or one of the files changes.
pub(crate) fn check_style_variables(
    server: Res<AssetServer>,
    manifest_state: Res<RuntimeUiManifestState>,
    texts: Option<Res<Assets<TextAsset>>>,
    events: Option<Res<Messages<AssetEvent<TextAsset>>>>,
    mut cursor: Local<MessageCursor<AssetEvent<TextAsset>>>,
    mut check: ResMut<StyleVariableCheck>,
    mut diagnostics: ResMut<RuntimeUiDiagnostics>,
) {
    let (Some(texts), Some(events)) = (texts, events) else {
        return;
    };
    let mut changed = false;
    for event in cursor.read(&events) {
        if let AssetEvent::Modified { id } = event
            && let Some(file) = check
                .files
                .values_mut()
                .find(|file| file.handle.id() == *id)
        {
            file.text = None;
            changed = true;
        }
    }
    if check.manifest != Some(manifest_state.revision) {
        check.manifest = Some(manifest_state.revision);
        changed = true;
    }
    if !changed && !check.waiting {
        return;
    }
    let Some(manifest) = manifest_state.manifest() else {
        diagnostics.replace_kind(RuntimeUiDiagnosticKind::StyleVariableUnknown, Vec::new());
        return;
    };
    // A surface with copies is checked as itself, also while it has none.
    let surfaces = || {
        let templates = &manifest_state.instance_templates;
        let own = |surface: &&RuntimeUiSurfaceDefinition| {
            !templates.iter().any(|template| {
                surface.template == template.template
                    && surface
                        .id
                        .strip_prefix(template.id.as_str())
                        .is_some_and(|name| name.starts_with('-'))
            })
        };
        manifest.surfaces.iter().filter(own).chain(templates)
    };
    let sheets = surface_stylesheets(surfaces());
    for (_, path) in &sheets {
        check.open(&server, path.clone());
    }
    if !check.read(&server, &texts) && !changed {
        return;
    }
    let theme = style::runtime_style_variables();
    let published = manifest::style_variables(surfaces());
    let mut current: Vec<RuntimeUiDiagnostic> = Vec::new();
    for (surface, root) in &sheets {
        let Some(files) = check.reach(root) else {
            continue;
        };
        let defined = |name: &str| {
            theme.contains(format!("--{name}").as_str())
                || files
                    .iter()
                    .any(|(_, text)| text.defines.iter().any(|defined| defined == name))
                || name
                    .strip_prefix("ui-")
                    .is_some_and(|name| published.contains(name))
        };
        for (file, text) in &files {
            for name in text.uses.iter().filter(|name| !defined(name)) {
                let subject = format!("--{name}");
                if current
                    .iter()
                    .any(|known| known.surface == *surface && known.subject == subject)
                {
                    continue;
                }
                let hint = if name.starts_with("ui-") && name.contains('_') {
                    "; a published name reaches CSS with `-` for each `_`"
                } else if name.starts_with("ui-") {
                    "; the manifest admits a value to CSS with a `css` binding or a `css` row field"
                } else {
                    ""
                };
                current.push(RuntimeUiDiagnostic {
                    surface: (*surface).to_owned(),
                    kind: RuntimeUiDiagnosticKind::StyleVariableUnknown,
                    file: (*file).to_owned(),
                    subject,
                    reason: format!("`var(--{name})` reads a variable that nothing defines{hint}"),
                });
            }
        }
    }
    diagnostics.replace_kind(RuntimeUiDiagnosticKind::StyleVariableUnknown, current);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stylesheet_is_read_for_its_variables_and_imports() {
        let read = read_style(
            "@import \"base.css\";\n/* var(--gone) */\n:root { --own: 2px; }\n\
             .a { width: var(--ui-image_w); color: var( --text-color ); margin: var(--own); }",
        );
        assert_eq!(read.uses, ["ui-image_w", "text-color", "own"]);
        assert_eq!(read.defines, ["own"]);
        assert_eq!(read.imports, ["base.css"]);
        assert_eq!(
            imported("ui/panel.css", "base.css").as_deref(),
            Some("ui/base.css")
        );
    }
}
