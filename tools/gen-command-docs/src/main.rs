//! Generates `docs/commands-reference.md` from the runtime command schema.
//!
//! Capture schemas from owned, settled production sessions. A windowed host
//! supplies the workbench/Modelica commands; feature-specific hosts may add
//! commands that must be unioned into the generated reference.
//!
//! ```sh
//! mkdir -p .cache/command-docs
//! curl -sf http://127.0.0.1:4101/api/commands/schema > .cache/command-docs/gui.json
//! cargo run -p gen-command-docs -- --schema .cache/command-docs/gui.json
//! ```
//!
//! Runtime discovery owns command membership and visibility. Source parsing
//! supplies only documentation comments and defining paths. Commands absent
//! from the supplied runtime schemas are excluded from the reference.
//!
//! This native development tool owns filesystem input and Markdown output.
#![allow(clippy::disallowed_methods)]

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Component, Path, PathBuf},
};

use quote::ToTokens;
use serde::Deserialize;
use syn::{Attribute, Field, ItemStruct, visit::Visit};

// ── The runtime schema (`DiscoverSchema`) ───────────────────────────────────

/// One command as the app itself reports it. Field order/types come from
/// `bevy_reflect`, so they are what the deserializer actually accepts.
#[derive(Debug, Deserialize)]
struct SchemaCommand {
    name: String,
    #[serde(default)]
    fields: Vec<SchemaField>,
}

#[derive(Debug, Deserialize)]
struct SchemaField {
    name: String,
    type_name: String,
}

/// The response body of `GET /api/commands/schema` (or a `DiscoverSchema`
/// `POST /api/commands`). Both wrap the payload in the API envelope
/// (`{"data": {"commands": [...]}}`); a bare `{"commands": [...]}` is accepted
/// too, so a hand-dumped schema works.
#[derive(Debug, Deserialize)]
struct SchemaEnvelope {
    data: Option<ApiSchema>,
    commands: Option<Vec<SchemaCommand>>,
}

#[derive(Debug, Deserialize)]
struct ApiSchema {
    commands: Vec<SchemaCommand>,
}

fn load_schema(path: &Path) -> Vec<SchemaCommand> {
    let raw = fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("cannot read schema `{}`: {e}", path.display()));
    let env: SchemaEnvelope = serde_json::from_str(&raw)
        .unwrap_or_else(|e| panic!("`{}` is not a DiscoverSchema response: {e}", path.display()));
    env.data
        .map(|d| d.commands)
        .or(env.commands)
        .unwrap_or_else(|| panic!("`{}` has no `commands` array", path.display()))
}

// ── Source scrape (prose only) ──────────────────────────────────────────────

#[derive(Clone, Default)]
struct FieldDoc {
    ty: String,
    doc: String,
}

#[derive(Clone)]
struct SourceInfo {
    doc: String,
    /// field name → its `///` doc + written-out Rust type.
    fields: BTreeMap<String, FieldDoc>,
    rel_file: String,
    crate_name: String,
}

/// Repo root = two levels up from this package's manifest dir.
fn repo_root() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest
        .parent()
        .and_then(|p| p.parent())
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Join a command/field's `#[doc = "..."]` attrs into one trimmed block whose
/// links resolve from the generated page.
fn doc_of(attrs: &[Attribute]) -> String {
    let mut lines: Vec<String> = Vec::new();
    for a in attrs {
        if !a.path().is_ident("doc") {
            continue;
        }
        if let Ok(nv) = a.meta.require_name_value() {
            if let syn::Expr::Lit(syn::ExprLit {
                lit: syn::Lit::Str(s),
                ..
            }) = &nv.value
            {
                lines.push(s.value().trim_end().to_string());
            }
        }
    }
    while lines.last().map(|l| l.trim().is_empty()).unwrap_or(false) {
        lines.pop();
    }
    strip_rustdoc_link_targets(&lines.join("\n"))
}

/// Replace each inline link of a scraped `///` block by its link text, unless
/// the link names an absolute `http(s)` URL.
///
/// A doc comment's other link targets are rustdoc item paths (`crate::Foo`) or
/// rustdoc pages (`../krate/struct.Foo.html`), which do not resolve from
/// `docs/`. Code spans, fenced code blocks and images are copied unchanged.
fn strip_rustdoc_link_targets(doc: &str) -> String {
    let mut out = String::with_capacity(doc.len());
    let mut in_fence = false;
    let mut i = 0;
    while i < doc.len() {
        if i == 0 || doc.as_bytes()[i - 1] == b'\n' {
            let line_end = doc[i..].find('\n').map_or(doc.len(), |n| i + n + 1);
            let line = &doc[i..line_end];
            let marker = line.trim_start();
            let is_fence = marker.starts_with("```") || marker.starts_with("~~~");
            if is_fence {
                in_fence = !in_fence;
            }
            if is_fence || in_fence {
                out.push_str(line);
                i = line_end;
                continue;
            }
        }
        let rest = &doc[i..];
        let Some(c) = rest.chars().next() else {
            break;
        };
        match c {
            '\\' => {
                let len: usize = rest.chars().take(2).map(char::len_utf8).sum();
                out.push_str(&rest[..len]);
                i += len;
            }
            '`' => {
                let len = code_span_len(rest);
                out.push_str(&rest[..len]);
                i += len;
            }
            '[' if !out.ends_with('!') => match inline_link(rest) {
                Some((text, target, len)) => {
                    if target.starts_with("http://") || target.starts_with("https://") {
                        out.push_str(&rest[..len]);
                    } else {
                        out.push_str(text);
                    }
                    i += len;
                }
                None => {
                    out.push('[');
                    i += 1;
                }
            },
            _ => {
                out.push(c);
                i += c.len_utf8();
            }
        }
    }
    out
}

/// Byte length of the code span that opens `s`, or of its opening backtick run
/// alone when no run of the same length closes it within the paragraph.
fn code_span_len(s: &str) -> usize {
    let bytes = s.as_bytes();
    let open = bytes.iter().take_while(|b| **b == b'`').count();
    let mut i = open;
    while i < bytes.len() {
        match bytes[i] {
            b'`' => {
                let run = bytes[i..].iter().take_while(|b| **b == b'`').count();
                if run == open {
                    return i + run;
                }
                i += run;
            }
            b'\n' if bytes.get(i + 1) == Some(&b'\n') => return open,
            _ => i += 1,
        }
    }
    open
}

/// The inline link `[text](target)` that opens `s`: its text, its target and
/// its byte length.
fn inline_link(s: &str) -> Option<(&str, &str, usize)> {
    let close = closing_bracket(s)?;
    let after = &s[close + 1..];
    if !after.starts_with('(') {
        return None;
    }
    let mut depth = 0usize;
    for (n, c) in after.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some((&s[1..close], after[1..n].trim(), close + n + 2));
                }
            }
            '\n' => return None,
            _ => {}
        }
    }
    None
}

/// Byte index of the `]` that closes the `[` opening `s`, within the paragraph.
/// Brackets inside a code span do not count.
fn closing_bracket(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut depth = 0usize;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'`' => i += code_span_len(&s[i..]),
            b'[' => {
                depth += 1;
                i += 1;
            }
            b']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
                i += 1;
            }
            b'\n' if bytes.get(i + 1) == Some(&b'\n') => return None,
            _ => i += 1,
        }
    }
    None
}

/// True if the item is a command struct whose prose we should scrape.
///
/// That is `#[Command]` (matching `Command`, `crate::Command`,
/// `lunco_command_macro::Command`, …) OR a hand-written `#[reflect(Event, …)]`
/// struct. The second arm is not hypothetical: `lunco-core` cannot use its own
/// attribute macro (it emits absolute `::lunco_core::…` paths), so
/// `SpawnEntity` spells out what the macro would expand to. Matching only on
/// `#[Command]` reported it as undocumented while its `///` docs sat right
/// there in source — the doc was wrong about the code, which is the one thing
/// a generated reference must never be.
fn has_command_attr(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|a| {
        let Some(last) = a.path().segments.last() else {
            return false;
        };
        if last.ident == "Command" {
            return true;
        }
        // `#[reflect(Event, Default)]` — the hand-rolled equivalent.
        last.ident == "reflect"
            && a.parse_args_with(
                syn::punctuated::Punctuated::<syn::Path, syn::Token![,]>::parse_terminated,
            )
            .map(|args| args.iter().any(|p| p.is_ident("Event")))
            .unwrap_or(false)
    })
}

struct Collector {
    rel_file: String,
    crate_name: String,
    out: Vec<(String, SourceInfo)>,
}

impl<'ast> Visit<'ast> for Collector {
    fn visit_item_struct(&mut self, i: &'ast ItemStruct) {
        if has_command_attr(&i.attrs) {
            let mut fields = BTreeMap::new();
            for f in i.fields.iter() {
                let Some(name) = f.ident.as_ref().map(|n| n.to_string()) else {
                    continue;
                };
                fields.insert(
                    name,
                    FieldDoc {
                        ty: type_str(f),
                        doc: doc_of(&f.attrs),
                    },
                );
            }
            self.out.push((
                i.ident.to_string(),
                SourceInfo {
                    doc: doc_of(&i.attrs),
                    fields,
                    rel_file: self.rel_file.clone(),
                    crate_name: self.crate_name.clone(),
                },
            ));
        }
        syn::visit::visit_item_struct(self, i);
    }
}

/// Normalize a field's token stream spacing (`f64 , x` → `f64, x`).
fn type_str(f: &Field) -> String {
    f.ty.to_token_stream()
        .to_string()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .replace(" ,", ",")
}

/// Recursively collect `.rs` files, skipping `target/` and `tests/`.
///
/// `tests/` is skipped because integration tests define throwaway `#[Command]`
/// fixtures, and some reuse the name of a REAL command (`SetPorts` exists both
/// as `lunco-cosim`'s controllable-port write and as a two-field stub in
/// `lunco-scripting/tests`). Whichever the walk hit last won, so the reference
/// documented the real command with the fixture's file path and its empty
/// prose. A test fixture can never be the source of truth for a shipped verb.
fn walk_rs(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            let name = p.file_name().and_then(|n| n.to_str());
            if !matches!(name, Some("target") | Some("tests")) {
                walk_rs(&p, out);
            }
        } else if p.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(p);
        }
    }
}

/// `crates/<crate>/src/foo.rs` → `<crate>`.
fn crate_of(rel: &Path) -> String {
    let mut it = rel.components();
    if it.next().and_then(|c| match c {
        Component::Normal(s) => Some(s.to_str().unwrap_or("").to_string()),
        _ => None,
    }) != Some("crates".to_string())
    {
        return "?".to_string();
    }
    it.next()
        .and_then(|c| match c {
            Component::Normal(s) => s.to_str().map(|s| s.to_string()),
            _ => None,
        })
        .unwrap_or_else(|| "?".to_string())
}

/// Friendly domain title per crate, with a stable display order.
fn domain_title(crate_name: &str) -> (&'static str, u32) {
    match crate_name {
        "lunco-scene-commands" | "lunco-luncosim-edit-core" | "lunco-luncosim-edit-ui" => {
            ("Scene editing & authoring", 10)
        }
        "lunco-usd-commands" => ("USD / scenes", 11),
        "lunco-usd-bevy" | "lunco-usd-sim" | "lunco-usd-avian" => ("USD / scenes", 12),
        "lunco-modelica-core" | "lunco-modelica-ui" => ("Modelica modeling & simulation", 20),
        "lunco-cosim" => ("Co-simulation", 21),
        "lunco-mobility" | "lunco-hardware" | "lunco-controller" => {
            ("Vessels, mobility & control", 30)
        }
        "lunco-avatar" => ("Embodiment & possession", 31),
        "lunco-workbench" | "lunco-ui" => ("Workbench UI & panels", 40),
        "lunco-scripting" | "lunco-tools-rhai" => ("Scripting & scenarios", 50),
        "lunco-doc-bevy" | "lunco-doc" | "lunco-twin" | "lunco-twin-journal" => {
            ("Documents & twins", 60)
        }
        "lunco-experiments" => ("Experiments & sweeps", 61),
        "lunco-networking" => ("Networking", 70),
        "lunco-time" => ("Time & clock", 80),
        "lunco-celestial" | "lunco-celestial-ephemeris" | "lunco-environment" => {
            ("Celestial, environment & comms", 90)
        }
        "lunco-terrain-surface" | "lunco-terrain-globe" | "lunco-terrain-core" => ("Terrain", 91),
        "lunco-obstacle-field" => ("Obstacle fields", 92),
        "lunco-materials" => ("Shaders & materials", 93),
        "lunco-api" => ("API & schema", 94),
        "lunco-core" => ("Core", 95),
        _ => ("Other (source location unknown)", 99),
    }
}

/// The reflect type path is fully qualified (`alloc::string::String`,
/// `bevy_ecs::entity::Entity`). Show the last segment — that's what a caller
/// reads — but keep generics intact.
fn short_type(path: &str) -> String {
    match path.rsplit("::").next() {
        Some(s) if !s.is_empty() => s.to_string(),
        _ => path.to_string(),
    }
}

const USAGE: &str = "\
usage: cargo run -p gen-command-docs -- --schema <a.json> [--schema <b.json> ...]

  Each file is a DiscoverSchema response from an owned, settled production app.
  Runtime plugins and visibility determine which commands it contains.

  Use a windowed production session for the workbench/Modelica surface. Start
  the already-built binary through LUNCOSIM_BIN with an explicit free API port,
  wait for scene readiness and a stable schema, then capture it:

      mkdir -p .cache/command-docs
      curl -sf http://127.0.0.1:4101/api/commands/schema > .cache/command-docs/gui.json
      cargo run -p gen-command-docs -- --schema .cache/command-docs/gui.json

  Union additional feature-specific production schemas when needed. A numeric
  --no-ui schema alone cannot supply the workbench command surface. The tool
  requires runtime schemas and uses source only for prose and defining paths.
";

fn main() {
    let mut args = std::env::args().skip(1);
    // MULTIPLE schemas, unioned. No single running app knows every command: a headless
    // server has no workbench (so no `CaptureScreenshot`), and a GUI build has no
    // server-only verbs. Generating from one dump alone silently DELETES the other's
    // commands from this reference — which is how a doc that is confidently wrong gets made.
    let mut schema_paths: Vec<PathBuf> = Vec::new();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--schema" => schema_paths.extend(args.next().map(PathBuf::from)),
            "-h" | "--help" => {
                eprint!("{USAGE}");
                return;
            }
            other => {
                eprintln!("unknown argument `{other}`\n\n{USAGE}");
                std::process::exit(2);
            }
        }
    }
    if schema_paths.is_empty() {
        eprint!("{USAGE}");
        std::process::exit(2);
    }

    let root = repo_root();
    let out_path = root.join("docs/commands-reference.md");

    // 1. The authoritative list — the UNION of every dump, deduped by name. First definition
    //    of a name wins (they agree; a command is the same type wherever it is registered).
    let mut seen = std::collections::HashSet::new();
    let mut schema: Vec<SchemaCommand> = Vec::new();
    for path in &schema_paths {
        for cmd in load_schema(path) {
            if seen.insert(cmd.name.clone()) {
                schema.push(cmd);
            }
        }
    }
    eprintln!(
        "[gen-command-docs] {} commands from {} schema dump(s)",
        schema.len(),
        schema_paths.len()
    );
    schema.sort_by(|a, b| a.name.cmp(&b.name));

    // 2. The prose, scraped from source and joined by name.
    let mut files = Vec::new();
    walk_rs(&root.join("crates"), &mut files);
    let mut source: BTreeMap<String, SourceInfo> = BTreeMap::new();
    let mut files_scanned = 0u32;
    let mut parse_failures = 0u32;
    for f in &files {
        let rel = f
            .strip_prefix(&root)
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|_| f.clone());
        let Ok(src) = fs::read_to_string(f) else {
            continue;
        };
        let Ok(file) = syn::parse_file(&src) else {
            parse_failures += 1;
            continue;
        };
        files_scanned += 1;
        let mut col = Collector {
            rel_file: rel.to_string_lossy().replace('\\', "/"),
            crate_name: crate_of(&rel),
            out: Vec::new(),
        };
        col.visit_file(&file);
        for (name, info) in col.out {
            source.entry(name).or_insert(info);
        }
    }

    // 3. Join. The schema decides WHAT exists; source only decorates it.
    let schema_names: BTreeSet<&str> = schema.iter().map(|c| c.name.as_str()).collect();
    let unreachable: Vec<&String> = source
        .keys()
        .filter(|n| !schema_names.contains(n.as_str()))
        .collect();
    let undocumented: Vec<&str> = schema
        .iter()
        .map(|c| c.name.as_str())
        .filter(|n| source.get(*n).map(|s| s.doc.is_empty()).unwrap_or(true))
        .collect();
    let unknown_source: Vec<&str> = schema
        .iter()
        .map(|c| c.name.as_str())
        .filter(|n| !source.contains_key(*n))
        .collect();

    // Group by the crate the command is DEFINED in (schema doesn't carry that).
    let mut by_crate: BTreeMap<String, Vec<&SchemaCommand>> = BTreeMap::new();
    for c in &schema {
        let crate_name = source
            .get(&c.name)
            .map(|s| s.crate_name.clone())
            .unwrap_or_else(|| "?".to_string());
        by_crate.entry(crate_name).or_default().push(c);
    }
    let mut crates_sorted: Vec<(&String, &Vec<&SchemaCommand>)> = by_crate.iter().collect();
    crates_sorted.sort_by_key(|(c, _)| (domain_title(c).1, c.to_string()));

    // ── Emit markdown ───────────────────────────────────────────────────────
    let total = schema.len();
    let mut md = String::new();
    md.push_str("<!-- AUTO-GENERATED. Do not edit by hand.\n");
    md.push_str(
        "     Source of truth: the running app's `DiscoverSchema` (GET /api/commands/schema),\n",
    );
    md.push_str("     decorated with the `///` docs on each `#[Command]` struct.\n");
    md.push_str(
        "     Regenerate: cargo run -p gen-command-docs -- --schema <schema.json> [--schema <schema.json> ...] -->\n\n",
    );
    md.push_str("# Command Reference\n\n");
    md.push_str(
        "Every externally callable mutation in LunCoSim is a reflected typed command — an event dispatched through one\n\
         bus, reachable from the **HTTP API** (`POST /api/commands`, `{\"type\":\"ExecuteCommand\",\"command\":\"…\",\"params\":{…}}`),\n\
         **MCP**, and **rhai** (`cmd(\"CommandName\", #{ … })`). This page is generated from the\n\
         **runtime schema** the app itself advertises, so every command below is one you can\n\
         actually call, with the fields the deserializer actually accepts. See the\n\
         [Scripting Guide](scripting-guide.md) §4 for the rhai `cmd()`/`query()` bridge and the\n\
         [API doc](architecture/12-api.md) for the HTTP contract.\n\n",
    );
    md.push_str(&format!(
        "**{total} commands** across **{}** crates. ",
        by_crate.len()
    ));
    if undocumented.is_empty() {
        md.push_str("All documented.\n\n");
    } else {
        md.push_str(&format!(
            "{} command(s) lack a `///` description — marked _(no description)_ below, and shown \
             the same way in the MCP tool list an agent reads; add a doc comment on the struct to \
             fix it.\n\n",
            undocumented.len()
        ));
    }
    md.push_str(
        "> **Regenerate:** dump schemas from the running app(s), then\n\
         > `cargo run -p gen-command-docs -- --schema <gui.json> [--schema <headless.json> ...]` (see the tool's `--help`).\n\n",
    );

    // Quick-jump index.
    md.push_str("## Index\n\n");
    let mut last_domain: Option<&'static str> = None;
    for (crate_name, cmds) in &crates_sorted {
        let (domain, _) = domain_title(crate_name);
        if last_domain != Some(domain) {
            md.push_str(&format!("\n**{domain}**\n\n"));
            last_domain = Some(domain);
        }
        md.push_str(&format!(
            "- [`{}`](#{}) ({} command{})\n",
            crate_name,
            crate_name.replace('_', "-"),
            cmds.len(),
            if cmds.len() == 1 { "" } else { "s" },
        ));
    }
    md.push('\n');

    // Per-crate sections.
    md.push_str("---\n\n");
    let mut last_domain: Option<&'static str> = None;
    for (crate_name, cmds) in &crates_sorted {
        let (domain, _) = domain_title(crate_name);
        if last_domain != Some(domain) {
            md.push_str(&format!("## {domain}\n\n"));
            last_domain = Some(domain);
        }
        md.push_str(&format!(
            "### `{}` <a id=\"{}\"></a>\n\n",
            crate_name,
            crate_name.replace('_', "-"),
        ));
        for c in cmds.iter() {
            let src = source.get(&c.name);
            md.push_str(&format!("#### `{}`\n\n", c.name));
            match src.map(|s| s.doc.as_str()).unwrap_or("") {
                "" => md.push_str("*(no description — add a `///` doc on the struct)*\n\n"),
                doc => md.push_str(&format!("{doc}\n\n")),
            }
            if let Some(s) = src {
                md.push_str(&format!("- *defined in:* `{}`\n", s.rel_file));
            }
            if c.fields.is_empty() {
                md.push_str(&format!(
                    "- *fields:* none — call with `{}` (no params)\n\n",
                    c.name
                ));
            } else {
                md.push_str("\n| Field | Type | Description |\n|---|---|---|\n");
                for f in &c.fields {
                    let fd = src.and_then(|s| s.fields.get(&f.name));
                    // Prefer the written-out Rust type from source (`Option<f64>`
                    // reads better than the reflect path); fall back to the
                    // schema's, which is always present.
                    let ty = fd
                        .map(|d| d.ty.clone())
                        .unwrap_or_else(|| short_type(&f.type_name));
                    let desc = fd.map(|d| d.doc.replace('\n', " ")).unwrap_or_default();
                    let desc = if desc.trim().is_empty() {
                        " ".into()
                    } else {
                        desc
                    };
                    md.push_str(&format!("| `{}` | `{}` | {} |\n", f.name, ty, desc));
                }
                md.push('\n');
            }
        }
    }

    md.push_str("---\n\n");
    md.push_str(&format!(
        "<!-- {total} commands from the runtime schema; scanned {files_scanned} .rs files for docs \
         ({parse_failures} parse failure(s) skipped).\n"
    ));
    if !unknown_source.is_empty() {
        md.push_str(&format!(
            "     In the schema but no `#[Command]` struct found in source (macro-generated?): {}\n",
            unknown_source.join(", ")
        ));
    }
    if !unreachable.is_empty() {
        md.push_str(&format!(
            "     `#[Command]` in source but NOT in the runtime schema — test fixtures, hidden\n\
             \x20    (`ApiVisibility::hide`), or never registered; deliberately not documented: {}\n",
            unreachable
                .iter()
                .map(|s| s.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    md.push_str("-->\n");

    fs::write(&out_path, md).expect("write commands-reference.md");
    eprintln!(
        "wrote {} — {total} commands across {} crates",
        out_path.display(),
        by_crate.len()
    );
    if !undocumented.is_empty() {
        eprintln!(
            "\n{} command(s) with NO doc comment (they render as `_(no description)_` in the MCP \
             tool list an agent reads):\n  {}",
            undocumented.len(),
            undocumented.join("\n  ")
        );
    }
    if !unreachable.is_empty() {
        eprintln!(
            "\n{} `#[Command]` struct(s) in source are NOT in the runtime schema (hidden, \
             test-only, or unregistered) and were omitted:\n  {}",
            unreachable.len(),
            unreachable
                .iter()
                .map(|s| s.as_str())
                .collect::<Vec<_>>()
                .join("\n  ")
        );
    }
}

#[cfg(test)]
mod tests {
    use super::strip_rustdoc_link_targets;

    #[test]
    fn a_rustdoc_target_leaves_the_link_text() {
        assert_eq!(
            strip_rustdoc_link_targets(
                " the [`ControlAnimation`](lunco_time::ControlAnimation) command and\n \
                 [`PickHandle`](../lunco_workbench_file_dialog/struct.PickHandle.html)"
            ),
            " the `ControlAnimation` command and\n `PickHandle`"
        );
        assert_eq!(
            strip_rustdoc_link_targets(" [held for\n readiness](HeldForReadiness), then"),
            " held for\n readiness, then"
        );
    }

    #[test]
    fn other_text_is_unchanged() {
        for doc in [
            " See [the standard](https://openusd.org/release/api/index.html).",
            " A shortcut [`SaveDocument`] and an index `list[i](x)` stay.",
            " ```rhai\n let f = table[0](1);\n ```",
            " ![diagram](diagram.png) and `[f64; 3]` (three values)",
        ] {
            assert_eq!(strip_rustdoc_link_targets(doc), doc);
        }
    }
}
