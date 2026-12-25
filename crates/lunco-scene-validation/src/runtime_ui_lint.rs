//! Lint facts for runtime UI stylesheets (`lint.runtime_ui`).
//!
//! A stylesheet alone cannot say what its selectors style. The facts pair it
//! with the runtime UI manifest beside it (`runtime_surfaces.json`, which the
//! documented layout keeps with its templates and stylesheets) and with each
//! template that manifest renders under the stylesheet. Rust only reports
//! what was written, with the surfaces of the manifest's `parts` read as the
//! manifest's own: every rule's selector and declarations, the template
//! nodes each selector matches, and whether a matched node holds text. The
//! authored policy decides which declarations are faults. A manifest or
//! template that cannot be read is reported as such, so a missing pairing is
//! never read as a clean stylesheet.
//!
//! The Twin inspector also reports each runtime UI manifest of a Twin: the
//! files every surface and workspace page names, whether each exists, and the
//! properties each template declares and interpolates beside the surface's
//! bindings. The runtime projects a bound value only into a property its
//! template declares, so these facts are enough to find bindings and
//! interpolations that can never show a value.

use lunco_hooks::HookValue as H;

/// The manifest the lint reads beside a stylesheet.
pub(crate) const MANIFEST_NAME: &str = "runtime_surfaces.json";

/// The companion documents of one stylesheet, as read by the caller's reader.
#[derive(Default)]
pub(crate) struct UiCompanions {
    /// The manifest path and its text or read error.
    pub manifest: Option<(String, Result<String, String>)>,
    /// Template path and its text or read error.
    pub templates: Vec<(String, Result<String, String>)>,
}

/// Path of the manifest beside `stylesheet` (`/`-separated).
pub(crate) fn manifest_path(stylesheet: &str) -> String {
    match stylesheet.rfind('/') {
        Some(slash) => format!("{}/{MANIFEST_NAME}", &stylesheet[..slash]),
        None => MANIFEST_NAME.to_owned(),
    }
}

/// A boxed read of one companion document.
pub(crate) type CompanionRead =
    std::pin::Pin<Box<dyn std::future::Future<Output = Result<Vec<u8>, String>> + Send>>;

/// Whether `path` is a runtime UI stylesheet.
pub(crate) fn is_stylesheet(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("css"))
}

/// Read the manifest beside `stylesheet` and the templates it pairs with the
/// stylesheet through the caller's reader, the one that read the stylesheet.
pub(crate) async fn read_companions(
    stylesheet: &str,
    read: impl Fn(String) -> CompanionRead,
) -> UiCompanions {
    let text = |bytes: Result<Vec<u8>, String>| {
        bytes.and_then(|bytes| String::from_utf8(bytes).map_err(|error| error.to_string()))
    };
    let manifest = manifest_path(stylesheet);
    let mut manifest_text = text(read(manifest.clone()).await);
    if let Ok(root) = &manifest_text {
        manifest_text = match lunco_twin::document_part_paths(&manifest, root) {
            Ok(paths) => {
                let mut parts = Vec::new();
                for path in paths {
                    parts.push((text(read(path.clone()).await), path));
                }
                with_parts(root, parts)
            }
            Err(error) => Err(error),
        };
    }
    let mut templates = Vec::new();
    let paths = match &manifest_text {
        Ok(manifest) => templates_for(manifest, stylesheet),
        Err(_) => Ok(Vec::new()),
    };
    let manifest_text = match (manifest_text, paths) {
        (Ok(manifest), Ok(paths)) => {
            for path in paths {
                let template = text(read(path.clone()).await);
                templates.push((path, template));
            }
            Ok(manifest)
        }
        (Ok(_), Err(error)) | (Err(error), _) => Err(error),
    };
    UiCompanions {
        manifest: Some((manifest, manifest_text)),
        templates,
    }
}

/// The manifest `root` with the surfaces of its parts after its own, as one
/// manifest text. Each part comes with its text or read error and its path.
pub(crate) fn with_parts(
    root: &str,
    parts: Vec<(Result<String, String>, String)>,
) -> Result<String, String> {
    if parts.is_empty() {
        return Ok(root.to_owned());
    }
    let parse = |path: &str, text: &str| -> Result<serde_json::Value, String> {
        serde_json::from_str(text).map_err(|error| format!("{path}: {error}"))
    };
    let mut manifest = parse(MANIFEST_NAME, root)?;
    let mut surfaces = match manifest.get_mut("surfaces").map(serde_json::Value::take) {
        Some(serde_json::Value::Array(surfaces)) => surfaces,
        _ => Vec::new(),
    };
    for (text, path) in parts {
        let text = text.map_err(|error| format!("{path}: {error}"))?;
        lunco_twin::DocumentRole::RuntimeUi.check_kind(&path, &text)?;
        if let Some(serde_json::Value::Array(more)) = parse(&path, &text)?
            .get_mut("surfaces")
            .map(serde_json::Value::take)
        {
            surfaces.extend(more);
        }
    }
    let fields = manifest
        .as_object_mut()
        .ok_or_else(|| format!("{MANIFEST_NAME}: the manifest is not an object"))?;
    fields.remove("parts");
    fields.insert("surfaces".to_owned(), serde_json::Value::Array(surfaces));
    Ok(manifest.to_string())
}

/// Templates the manifest renders under `stylesheet`, as paths in the same
/// form as `stylesheet`. Manifest paths are relative to the Twin (or asset)
/// root, so the root is the part of `stylesheet` before its manifest path.
pub(crate) fn templates_for(manifest: &str, stylesheet: &str) -> Result<Vec<String>, String> {
    let value: serde_json::Value =
        serde_json::from_str(manifest).map_err(|error| format!("{MANIFEST_NAME}: {error}"))?;
    let mut out = Vec::new();
    let mut pair = |template: Option<&str>, sheet: Option<&str>| {
        let (Some(template), Some(sheet)) = (template, sheet) else {
            return;
        };
        let sheet = sheet.trim_start_matches("./");
        if let Some(root) = stylesheet.strip_suffix(sheet)
            && (root.is_empty() || root.ends_with('/'))
        {
            let path = format!("{root}{}", template.trim_start_matches("./"));
            if !out.contains(&path) {
                out.push(path);
            }
        }
    };
    let text = |value: &serde_json::Value, key: &str| {
        value.get(key).and_then(|v| v.as_str()).map(str::to_owned)
    };
    for surface in value
        .get("surfaces")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
    {
        let sheet = text(surface, "stylesheet");
        pair(text(surface, "template").as_deref(), sheet.as_deref());
        for collection in surface
            .get("collections")
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
        {
            pair(text(collection, "template").as_deref(), sheet.as_deref());
        }
        let pages = surface
            .get("workspace")
            .and_then(|w| w.get("pages"))
            .and_then(|v| v.as_array());
        for page in pages.into_iter().flatten() {
            let page_sheet = text(page, "stylesheet");
            pair(text(page, "template").as_deref(), page_sheet.as_deref());
            for collection in page
                .get("collections")
                .and_then(|v| v.as_array())
                .into_iter()
                .flatten()
            {
                pair(
                    text(collection, "template").as_deref(),
                    page_sheet.as_deref(),
                );
            }
        }
    }
    Ok(out)
}

/// One stylesheet rule.
#[derive(Debug, PartialEq)]
pub(crate) struct CssRule {
    pub selector: String,
    pub line: usize,
    pub declarations: Vec<(String, String)>,
}

/// Split a stylesheet into rules. At-rules with a block are entered (their
/// rules are kept), statement at-rules such as `@import` are skipped.
pub(crate) fn parse_stylesheet(text: &str) -> Result<Vec<CssRule>, String> {
    let mut clean = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("/*") {
        clean.push_str(&rest[..start]);
        let end = rest[start + 2..]
            .find("*/")
            .ok_or("stylesheet: unterminated comment")?;
        // Keep line numbers.
        clean.extend(
            rest[start..start + 2 + end + 2]
                .chars()
                .filter(|c| *c == '\n'),
        );
        rest = &rest[start + 2 + end + 2..];
    }
    clean.push_str(rest);
    let mut rules = Vec::new();
    parse_block(&clean, 0, &mut rules)?;
    Ok(rules)
}

fn line_at(text: &str, offset: usize, base: usize) -> usize {
    base + text[..offset].matches('\n').count()
}

fn parse_block(text: &str, base_line: usize, rules: &mut Vec<CssRule>) -> Result<(), String> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let rest = &text[i..];
        let Some(open) = rest.find(['{', ';', '}']) else {
            if rest.trim().is_empty() {
                break;
            }
            return Err(format!(
                "stylesheet line {}: `{}` has no block",
                line_at(text, i, base_line) + 1,
                rest.trim()
            ));
        };
        let head = rest[..open].trim();
        match rest.as_bytes()[open] {
            b';' => {
                // A statement at-rule such as `@import`.
                i += open + 1;
                continue;
            }
            b'}' => {
                return Err(format!(
                    "stylesheet line {}: unexpected `}}`",
                    line_at(text, i + open, base_line) + 1
                ));
            }
            _ => {}
        }
        let body_start = i + open + 1;
        let mut depth = 1;
        let mut j = body_start;
        while j < bytes.len() && depth > 0 {
            match bytes[j] {
                b'{' => depth += 1,
                b'}' => depth -= 1,
                _ => {}
            }
            j += 1;
        }
        if depth != 0 {
            return Err(format!(
                "stylesheet line {}: `{head}` is not closed",
                line_at(text, i, base_line) + 1
            ));
        }
        let body = &text[body_start..j - 1];
        let head_line = line_at(
            text,
            i + rest[..open].len() - rest[..open].trim_start().len(),
            base_line,
        );
        if head.starts_with('@') {
            parse_block(body, line_at(text, body_start, base_line), rules)?;
        } else {
            let declarations = body
                .split(';')
                .filter_map(|declaration| {
                    let (property, value) = declaration.split_once(':')?;
                    let property = property.trim();
                    (!property.is_empty())
                        .then(|| (property.to_ascii_lowercase(), value.trim().to_owned()))
                })
                .collect();
            rules.push(CssRule {
                selector: head.split_whitespace().collect::<Vec<_>>().join(" "),
                line: head_line + 1,
                declarations,
            });
        }
        i = j;
    }
    Ok(())
}

/// One element of a parsed template.
#[derive(Debug)]
pub(crate) struct TemplateNode {
    pub element: String,
    /// The authored `tag:ui_show` condition.
    pub show: Option<String>,
    pub id: Option<String>,
    pub classes: Vec<String>,
    pub parent: Option<usize>,
    /// The node or a descendant shows text.
    pub holds_text: bool,
}

/// Elements that draw text without a text child.
const TEXT_ELEMENTS: [&str; 4] = ["input", "select", "table", "chart"];

/// Read a HUI template's elements: name, `id`, `tag:class` and whether text is
/// shown at or below each one. `<property>` and `<template>` are not drawn.
/// A reader that accepts templates as the HUI parser does: a bare `&` in text
/// is text, and attribute values are taken as written.
fn template_reader(text: &str) -> quick_xml::Reader<&[u8]> {
    let mut reader = quick_xml::Reader::from_str(text);
    reader.config_mut().allow_dangling_amp = true;
    reader
}

pub(crate) fn parse_template(text: &str) -> Result<Vec<TemplateNode>, String> {
    use quick_xml::events::Event;
    let mut reader = template_reader(text);
    let mut nodes: Vec<TemplateNode> = Vec::new();
    let mut stack: Vec<Option<usize>> = Vec::new();
    let open = |nodes: &mut Vec<TemplateNode>,
                stack: &[Option<usize>],
                start: &quick_xml::events::BytesStart|
     -> Result<Option<usize>, String> {
        let element = String::from_utf8_lossy(start.name().as_ref()).to_string();
        if element == "property" || element == "template" {
            return Ok(None);
        }
        let mut id = None;
        let mut classes = Vec::new();
        let mut show = None;
        for attribute in start.attributes() {
            let attribute = attribute.map_err(|error| error.to_string())?;
            let value = String::from_utf8_lossy(&attribute.value).into_owned();
            match attribute.key.as_ref() {
                b"id" => id = Some(value),
                b"tag:ui_show" => show = Some(value),
                b"tag:class" => classes = value.split_whitespace().map(str::to_owned).collect(),
                _ => {}
            }
        }
        let parent = stack.iter().rev().find_map(|entry| *entry);
        let holds_text = TEXT_ELEMENTS.contains(&element.as_str());
        nodes.push(TemplateNode {
            element,
            show,
            id,
            classes,
            parent,
            holds_text,
        });
        Ok(Some(nodes.len() - 1))
    };
    let mark_text = |nodes: &mut Vec<TemplateNode>, mut at: Option<usize>| {
        while let Some(index) = at {
            nodes[index].holds_text = true;
            at = nodes[index].parent;
        }
    };
    let mut in_property = 0usize;
    loop {
        match reader.read_event() {
            Ok(Event::Start(start)) => {
                if start.name().as_ref() == b"property" {
                    in_property += 1;
                }
                let index = open(&mut nodes, &stack, &start)?;
                if let Some(index) = index
                    && nodes[index].holds_text
                {
                    mark_text(&mut nodes, Some(index));
                }
                stack.push(index);
            }
            Ok(Event::Empty(start)) => {
                if let Some(index) = open(&mut nodes, &stack, &start)?
                    && nodes[index].holds_text
                {
                    mark_text(&mut nodes, Some(index));
                }
            }
            Ok(Event::End(end)) => {
                if end.name().as_ref() == b"property" {
                    in_property = in_property.saturating_sub(1);
                }
                stack.pop();
            }
            Ok(Event::Text(text)) => {
                if in_property == 0 && !String::from_utf8_lossy(text.as_ref()).trim().is_empty() {
                    let current = stack.iter().rev().find_map(|entry| *entry);
                    mark_text(&mut nodes, current);
                }
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(error) => {
                return Err(format!(
                    "template position {}: {error}",
                    reader.error_position()
                ));
            }
        }
    }
    Ok(nodes)
}

/// One compound selector: element, id, classes.
#[derive(Debug, Default)]
struct Compound {
    element: Option<String>,
    id: Option<String>,
    classes: Vec<String>,
}

/// A complex selector, left to right: each compound and whether a child
/// combinator (`>`) joins it to the compound on its left.
type Complex = Vec<(Compound, bool)>;

/// Parse one complex selector. `None` when it uses a feature the matcher does
/// not model (attribute selectors, sibling combinators).
fn parse_complex(selector: &str) -> Option<Complex> {
    let spaced = selector.replace('>', " > ");
    let mut parts: Complex = Vec::new();
    let mut child = false;
    for token in spaced.split_whitespace() {
        if token == ">" {
            child = true;
            continue;
        }
        if token.contains(['[', '+', '~']) {
            return None;
        }
        // Pseudo-classes and pseudo-elements select states of the same node.
        let token = token.split(':').next().unwrap_or_default();
        let mut compound = Compound::default();
        let mut current = String::new();
        let mut kind = 'e';
        let flush = |kind: char, current: &mut String, compound: &mut Compound| {
            if current.is_empty() {
                return;
            }
            let value = std::mem::take(current);
            match kind {
                '#' => compound.id = Some(value),
                '.' => compound.classes.push(value),
                _ if value != "*" => compound.element = Some(value),
                _ => {}
            }
        };
        for c in token.chars() {
            if c == '#' || c == '.' {
                flush(kind, &mut current, &mut compound);
                kind = c;
            } else {
                current.push(c);
            }
        }
        flush(kind, &mut current, &mut compound);
        parts.push((compound, child));
        child = false;
    }
    (!parts.is_empty()).then_some(parts)
}

fn compound_matches(compound: &Compound, node: &TemplateNode) -> bool {
    compound
        .element
        .as_ref()
        .is_none_or(|element| *element == node.element)
        && compound
            .id
            .as_ref()
            .is_none_or(|id| node.id.as_ref() == Some(id))
        && compound
            .classes
            .iter()
            .all(|class| node.classes.contains(class))
}

/// Whether `nodes[index]` matches the selector, matching its rightmost
/// compound first and walking ancestors for the rest.
fn complex_matches(complex: &Complex, nodes: &[TemplateNode], index: usize) -> bool {
    fn at(complex: &Complex, k: usize, nodes: &[TemplateNode], index: usize) -> bool {
        let (compound, child) = &complex[k];
        if !compound_matches(compound, &nodes[index]) {
            return false;
        }
        if k == 0 {
            return true;
        }
        let mut parent = nodes[index].parent;
        while let Some(candidate) = parent {
            if at(complex, k - 1, nodes, candidate) {
                return true;
            }
            if *child {
                return false;
            }
            parent = nodes[candidate].parent;
        }
        false
    }
    at(complex, complex.len() - 1, nodes, index)
}

/// The lint facts for one stylesheet and its companions.
pub(crate) fn facts(stylesheet: &str, rules: &[CssRule], companions: &UiCompanions) -> H {
    let templates: Vec<(String, Result<Vec<TemplateNode>, String>)> = companions
        .templates
        .iter()
        .map(|(path, text)| {
            (
                path.clone(),
                text.clone().and_then(|text| parse_template(&text)),
            )
        })
        .collect();
    let rule_facts = rules
        .iter()
        .map(|rule| {
            let mut resolved = true;
            let mut matches = Vec::new();
            for selector in rule.selector.split(',') {
                let Some(complex) = parse_complex(selector.trim()) else {
                    resolved = false;
                    continue;
                };
                for (path, nodes) in &templates {
                    let Ok(nodes) = nodes else { continue };
                    for (index, node) in nodes.iter().enumerate() {
                        if complex_matches(&complex, nodes, index) {
                            matches.push(H::map([
                                ("template", H::str(path.clone())),
                                ("element", H::str(node.element.clone())),
                                ("id", node.id.clone().map_or(H::Unit, H::str)),
                                (
                                    "classes",
                                    H::Array(node.classes.iter().cloned().map(H::str).collect()),
                                ),
                                ("holds_text", H::Bool(node.holds_text)),
                            ]));
                        }
                    }
                }
            }
            H::map([
                ("selector", H::str(rule.selector.clone())),
                ("line", H::Int(rule.line as i64)),
                (
                    "declarations",
                    H::Array(
                        rule.declarations
                            .iter()
                            .map(|(property, value)| {
                                H::map([
                                    ("property", H::str(property.clone())),
                                    ("value", H::str(value.clone())),
                                ])
                            })
                            .collect(),
                    ),
                ),
                ("matches", H::Array(matches)),
                ("resolved", H::Bool(resolved)),
            ])
        })
        .collect();
    let read = |path: &str, result: Result<(), &String>| {
        H::map([
            ("path", H::str(path.to_owned())),
            ("readable", H::Bool(result.is_ok())),
            (
                "error",
                result.err().map_or(H::Unit, |error| H::str(error.clone())),
            ),
        ])
    };
    let manifest = companions
        .manifest
        .as_ref()
        .map_or(H::Unit, |(path, text)| {
            read(path, text.as_ref().map(|_| ()))
        });
    H::map([
        ("document", H::str("stylesheet")),
        ("stylesheet", H::str(stylesheet.to_owned())),
        ("manifest", manifest),
        (
            "templates",
            H::Array(
                templates
                    .iter()
                    .map(|(path, nodes)| read(path, nodes.as_ref().map(|_| ())))
                    .collect(),
            ),
        ),
        ("rules", H::Array(rule_facts)),
    ])
}

/// The properties one template declares with `<property name>` and the ones
/// it interpolates as `{name}` in text or attribute values.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct TemplateProperties {
    pub declared: Vec<String>,
    pub used: Vec<String>,
}

pub(crate) fn template_properties(text: &str) -> Result<TemplateProperties, String> {
    use quick_xml::events::Event;
    let mut reader = template_reader(text);
    let mut out = TemplateProperties::default();
    let mut in_property = 0usize;
    let scan = |value: &str, used: &mut Vec<String>| {
        let mut rest = value;
        while let Some(open) = rest.find('{') {
            let after = &rest[open + 1..];
            let Some(close) = after.find('}') else { break };
            let name = &after[..close];
            if !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
                && !used.iter().any(|known| known == name)
            {
                used.push(name.to_owned());
            }
            rest = &after[close + 1..];
        }
    };
    let element = |start: &quick_xml::events::BytesStart,
                   out: &mut TemplateProperties,
                   in_property: usize|
     -> Result<(), String> {
        for attribute in start.attributes() {
            let attribute = attribute.map_err(|error| error.to_string())?;
            let value = String::from_utf8_lossy(&attribute.value);
            if start.name().as_ref() == b"property" && attribute.key.as_ref() == b"name" {
                if !out.declared.iter().any(|known| *known == value) {
                    out.declared.push(value.to_string());
                }
            } else if in_property == 0 {
                scan(&value, &mut out.used);
            }
        }
        Ok(())
    };
    loop {
        match reader.read_event() {
            Ok(Event::Start(start)) => {
                element(&start, &mut out, in_property)?;
                if start.name().as_ref() == b"property" {
                    in_property += 1;
                }
            }
            Ok(Event::Empty(start)) => element(&start, &mut out, in_property)?,
            Ok(Event::End(end)) => {
                if end.name().as_ref() == b"property" {
                    in_property = in_property.saturating_sub(1);
                }
            }
            Ok(Event::Text(text)) if in_property == 0 => {
                scan(&String::from_utf8_lossy(text.as_ref()), &mut out.used);
            }
            Ok(Event::Eof) => return Ok(out),
            Ok(_) => {}
            Err(error) => {
                return Err(format!(
                    "template position {}: {error}",
                    reader.buffer_position()
                ));
            }
        }
    }
}

/// Lint facts for the runtime UI manifest a Twin declares, whose `kind` the
/// caller checked; `None` when `text` is not JSON. `files` are the Twin's files; manifest paths are
/// relative to the Twin root, and a path with a scheme names an asset outside
/// the Twin, which this inspection does not read.
pub(crate) fn manifest_facts(
    manifest: &str,
    text: &str,
    files: &[std::path::PathBuf],
    read_text: &dyn Fn(&std::path::Path) -> Result<String, String>,
) -> Option<H> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    let field = |value: &serde_json::Value, key: &str| {
        value.get(key).and_then(|v| v.as_str()).map(str::to_owned)
    };
    let array = |value: &serde_json::Value, key: &str| {
        value
            .get(key)
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default()
    };
    let read = |path: &str| -> (bool, Result<String, String>) {
        if path.contains("://") {
            return (true, Err("outside the Twin".to_owned()));
        }
        let relative = std::path::Path::new(path.trim_start_matches("./"));
        if !files.iter().any(|file| file == relative) {
            return (false, Err("no such file in the Twin".to_owned()));
        }
        (false, read_text(relative))
    };
    let file_fact = |role: &str, path: &str, external: bool, read: &Result<String, String>| {
        H::map([
            ("role", H::str(role.to_owned())),
            ("path", H::str(path.to_owned())),
            ("external", H::Bool(external)),
            ("readable", H::Bool(read.is_ok())),
            (
                "error",
                match read {
                    Ok(_) => H::Unit,
                    Err(error) => H::str(error.clone()),
                },
            ),
        ])
    };
    let shown_when = |text: &Result<String, String>| -> Vec<String> {
        text.as_ref()
            .ok()
            .and_then(|text| parse_template(text).ok())
            .into_iter()
            .flatten()
            .filter_map(|node| node.show)
            .collect()
    };
    let names = |names: &[String]| H::Array(names.iter().cloned().map(H::str).collect());
    let entry = |id: String, owner: &serde_json::Value| -> H {
        let mut files = Vec::new();
        let template = field(owner, "template").unwrap_or_default();
        let (external, template_text) = read(&template);
        files.push(file_fact("template", &template, external, &template_text));
        let stylesheet = field(owner, "stylesheet").unwrap_or_default();
        let (external, stylesheet_text) = read(&stylesheet);
        files.push(file_fact(
            "stylesheet",
            &stylesheet,
            external,
            &stylesheet_text,
        ));
        let mut conditions = shown_when(&template_text);
        for collection in array(owner, "collections") {
            let row = field(&collection, "template").unwrap_or_default();
            let (external, row_text) = read(&row);
            files.push(file_fact("row template", &row, external, &row_text));
            conditions.extend(shown_when(&row_text));
        }
        let properties = template_text
            .as_ref()
            .ok()
            .map(|text| template_properties(text));
        let bindings = owner
            .get("bindings")
            .and_then(|b| b.as_object())
            .map(|bindings| {
                bindings
                    .iter()
                    .map(|(name, binding)| {
                        H::map([
                            ("name", H::str(name.clone())),
                            (
                                "css",
                                H::Bool(binding.get("css").and_then(|c| c.as_bool()) == Some(true)),
                            ),
                        ])
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        H::map([
            ("id", H::str(id)),
            ("files", H::Array(files)),
            (
                "template_checked",
                H::Bool(matches!(properties, Some(Ok(_)))),
            ),
            (
                "template_error",
                match &properties {
                    Some(Err(error)) => H::str(error.clone()),
                    _ => H::Unit,
                },
            ),
            (
                "declared",
                match &properties {
                    Some(Ok(properties)) => names(&properties.declared),
                    _ => H::Array(Vec::new()),
                },
            ),
            (
                "used",
                match &properties {
                    Some(Ok(properties)) => names(&properties.used),
                    _ => H::Array(Vec::new()),
                },
            ),
            ("bindings", H::Array(bindings)),
            ("conditions", names(&conditions)),
        ])
    };
    let mut surfaces = Vec::new();
    for surface in array(&value, "surfaces") {
        let id = field(&surface, "id").unwrap_or_default();
        surfaces.push(entry(id.clone(), &surface));
        if let Some(workspace) = surface.get("workspace") {
            for page in array(workspace, "pages") {
                let page_id = field(&page, "id").unwrap_or_default();
                surfaces.push(entry(format!("{id}/{page_id}"), &page));
            }
        }
    }
    Some(H::map([
        ("document", H::str("manifest")),
        ("manifest", H::str(manifest.to_owned())),
        ("surfaces", H::Array(surfaces)),
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stylesheet_rules_keep_selectors_lines_and_declarations() {
        let rules = parse_stylesheet(
            "@import \"a.css\";\n/* note\n */\n#a, .b > text { scale: 1.2; color: red }\n@media (min-width: 10px) {\n  .c { transform: scale(2) }\n}\n",
        )
        .unwrap();
        assert_eq!(rules.len(), 2);
        assert_eq!(rules[0].selector, "#a, .b > text");
        assert_eq!(rules[0].line, 4);
        assert_eq!(rules[0].declarations[0], ("scale".into(), "1.2".into()));
        assert_eq!(rules[1].selector, ".c");
        assert_eq!(rules[1].line, 6);
        assert!(parse_stylesheet(".a { color: red").is_err());
    }

    #[test]
    fn selectors_match_template_nodes_and_text_is_found() {
        let nodes = parse_template(
            r#"<template><property name="t">x</property>
                <node id="root" tag:class="card wide">
                  <node id="art" />
                  <text id="label">{t}</text>
                  <node id="box"><button id="go"><text>Go</text></button></node>
                </node></template>"#,
        )
        .unwrap();
        let find = |selector: &str| {
            let complex = parse_complex(selector).unwrap();
            nodes
                .iter()
                .enumerate()
                .filter(|(i, _)| complex_matches(&complex, &nodes, *i))
                .map(|(_, node)| node.id.clone().unwrap_or_default())
                .collect::<Vec<_>>()
        };
        assert_eq!(find("#root"), ["root"]);
        assert_eq!(find(".card.wide text"), ["label", ""]);
        assert_eq!(find("#root > text"), ["label"]);
        assert_eq!(find("#box > text"), Vec::<String>::new());
        assert_eq!(find("button:hover"), ["go"]);
        let holds = |id: &str| {
            nodes
                .iter()
                .find(|n| n.id.as_deref() == Some(id))
                .unwrap()
                .holds_text
        };
        assert!(holds("root") && holds("label") && holds("box") && holds("go"));
        assert!(!holds("art"));
        assert!(parse_complex("a + b").is_none());
    }

    #[test]
    fn manifest_pairs_templates_with_the_stylesheet_by_root() {
        let manifest = r#"{"kind":"lunco.runtime-ui-manifest.v1","surfaces":[
            {"id":"a","template":"ui/a.html","stylesheet":"ui/a.css",
             "collections":[{"template":"ui/row.html"}]},
            {"id":"b","template":"ui/b.html","stylesheet":"ui/b.css"}]}"#;
        assert_eq!(
            templates_for(manifest, "/twin/ui/a.css").unwrap(),
            ["/twin/ui/a.html", "/twin/ui/row.html"]
        );
        assert!(
            templates_for(manifest, "/twin/ui/c.css")
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            manifest_path("/twin/ui/a.css"),
            "/twin/ui/runtime_surfaces.json"
        );
    }

    #[test]
    fn template_properties_separate_declarations_from_interpolations() {
        let properties = template_properties(
            r#"<template>
  <property name="title">{not_used}</property>
  <node id="root" tag:action="{action}">
    <text>{title} of {count}</text>
  </node>
</template>"#,
        )
        .expect("template parses");
        assert_eq!(properties.declared, ["title"]);
        assert_eq!(properties.used, ["action", "title", "count"]);
    }

    #[test]
    fn parts_give_their_surfaces_to_the_manifest() {
        let root = r#"{"kind":"lunco.runtime-ui-manifest.v1","parts":["b.json"],"surfaces":[
            {"template":"ui/a.html","stylesheet":"ui/a.css"}]}"#;
        let part = r#"{"kind":"lunco.runtime-ui-manifest.v1","surfaces":[
            {"template":"ui/b.html","stylesheet":"ui/a.css"}]}"#;
        let merged = with_parts(root, vec![(Ok(part.to_owned()), "ui/b.json".to_owned())]).unwrap();
        assert_eq!(
            templates_for(&merged, "/twin/ui/a.css").unwrap(),
            ["/twin/ui/a.html", "/twin/ui/b.html"]
        );
        let unread = with_parts(root, vec![(Err("gone".to_owned()), "ui/b.json".to_owned())]);
        assert_eq!(unread.unwrap_err(), "ui/b.json: gone");
    }

    #[test]
    fn manifest_facts_report_missing_files() {
        let files = [std::path::PathBuf::from("ui/a.html")];
        let read = |_: &std::path::Path| Ok("<template><node/></template>".to_owned());
        let facts = manifest_facts(
            "ui/runtime_surfaces.json",
            r#"{"kind":"lunco.runtime-ui-manifest.v1","surfaces":[
                {"id":"a","template":"ui/a.html","stylesheet":"ui/a.css"}]}"#,
            &files,
            &read,
        )
        .expect("a manifest");
        let text = format!("{facts:?}");
        assert!(text.contains("no such file in the Twin"), "{text}");
    }
}
