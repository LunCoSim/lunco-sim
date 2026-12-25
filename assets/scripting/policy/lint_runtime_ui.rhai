// Runtime UI rules for stylesheets (ValidateAsset on a `.css` file) and for
// the runtime UI manifests of a Twin (ValidateTwin, RunLint scope "twin").
//
// Stylesheet facts: Rust supplies each rule's selector and
// declarations, the template nodes the selector matches through the manifest
// beside the stylesheet, and whether each node shows text; this policy decides
// what is a fault.
//
// scale-over-text: `scale` or `transform: scale(...)` on a node that shows
// text, or on one of its containers. Glyphs are rasterized at the authored
// size, so scaling stretches them; size text with the theme's --font-* tokens
// and rem, and size boxes with lengths, instead.
// scale-unchecked: a scaling rule whose targets could not be read (no
// manifest beside the stylesheet, an unreadable template, or a selector the
// matcher does not model), so the text check did not run.
// Manifest facts: each surface and workspace page with the files it names,
// the properties its template declares and interpolates, and its bindings.
// The runtime projects a value only into a declared property.
//
// ui-file-missing: a template, stylesheet or row template the manifest names
// is not in the Twin or cannot be read, so the surface cannot render.
// ui-template-invalid: the template does not parse.
// ui-binding-undeclared: a binding targets a property the template does not
// declare with <property>, so its value is never shown.
// ui-property-undeclared: the template interpolates {name} without declaring
// it, so nothing can supply it and the text shows the placeholder.
// ui-condition-invalid: a `tag:ui_show` condition the runtime cannot read, so
// the element always shows.
fn finding(rule, severity, subject, message) {
  #{ rule: rule, severity: severity, subject: subject, message: message }
}

fn is_identity(value) {
  let v = value.to_lower();
  v == "1" || v == "none" || v == "1 1" || v == "scale(1)"
}

fn scales(declaration) {
  let property = declaration.property;
  let value = declaration.value.to_lower();
  if property == "scale" { return !is_identity(value); }
  property == "transform" && value.contains("scale") && !is_identity(value)
}

fn node_name(node) {
  if node.id != () { node.element + "#" + node.id } else { node.element }
}

// `name`, `!name`, `name=a|b` or `name!=a|b`.
fn is_condition(text) {
  let name = text;
  let equals = text.index_of("=");
  if equals >= 0 {
    name = text.sub_string(0, equals);
    if name.ends_with("!") { name.pop(); }
  } else if name.starts_with("!") {
    name = name.sub_string(1);
  }
  name.trim();
  if name == "" { return false; }
  for c in name {
    if !"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_-.".contains(c) { return false; }
  }
  true
}

fn lint_manifest(facts) {
  let findings = [];
  for surface in facts.surfaces {
    for file in surface.files {
      if !file.external && !file.readable {
        findings.push(finding("ui-file-missing", "error", surface.id,
          facts.manifest + ": surface `" + surface.id + "` names " + file.role + " `" + file.path
            + "`: " + file.error + "."));
      }
    }
    if surface.template_error != () {
      findings.push(finding("ui-template-invalid", "error", surface.id,
        facts.manifest + ": surface `" + surface.id + "` template does not parse: "
          + surface.template_error + "."));
    }
    if !surface.template_checked { continue; }
    for condition in surface.conditions {
      if !is_condition(condition) {
        findings.push(finding("ui-condition-invalid", "error", surface.id + "/" + condition,
          facts.manifest + ": surface `" + surface.id + "` has ui_show `" + condition
            + "`; write `state=ready|failed`, `state!=idle`, `busy` or `!busy`."));
      }
    }
    for binding in surface.bindings {
      if !surface.declared.contains(binding.name) {
        findings.push(finding("ui-binding-undeclared", "warn", surface.id + "/" + binding.name,
          facts.manifest + ": surface `" + surface.id + "` binds `" + binding.name
            + "`, but its template declares no <property name=\"" + binding.name
            + "\">, so the value is never shown."));
      }
    }
    for name in surface.used {
      if !surface.declared.contains(name) {
        findings.push(finding("ui-property-undeclared", "warn", surface.id + "/" + name,
          facts.manifest + ": surface `" + surface.id + "` template uses {" + name
            + "} without declaring <property name=\"" + name
            + "\">, so nothing can supply it."));
      }
    }
  }
  findings
}

fn lint_runtime_ui(facts) {
  if facts.document == "manifest" { return lint_manifest(facts); }
  let findings = [];
  // A stylesheet that does not parse has no rule facts; its parse error is
  // already the report's error.
  if !facts.contains("rules") { return findings; }
  let manifest_ok = facts.manifest != () && facts.manifest.readable;
  let unreadable = facts.templates.filter(|t| !t.readable);
  for rule in facts.rules {
    let scaling = rule.declarations.filter(|d| scales(d));
    if scaling.is_empty() { continue; }
    let at = facts.stylesheet + ":" + rule.line;
    let declared = scaling[0].property + ": " + scaling[0].value;
    let texts = rule.matches.filter(|m| m.holds_text);
    if !texts.is_empty() {
      let names = [];
      for node in texts { names.push(node_name(node) + " in " + node.template); }
      findings.push(finding("scale-over-text", "warn", rule.selector,
        "`" + rule.selector + "` (" + at + ") applies `" + declared + "` to nodes that show text: "
          + names + ". Scaling stretches glyphs rasterized at the authored size; size text with "
          + "--font-* tokens and rem, and boxes with lengths."));
      continue;
    }
    let reason = if !manifest_ok {
      let why = if facts.manifest == () { "no manifest" } else { facts.manifest.error };
      "the runtime_surfaces.json beside the stylesheet could not be read (" + why + ")"
    } else if facts.templates.is_empty() {
      "no surface in runtime_surfaces.json uses this stylesheet"
    } else if !unreadable.is_empty() {
      "template " + unreadable[0].path + " could not be read (" + unreadable[0].error + ")"
    } else if !rule.resolved {
      "the selector uses a feature the matcher does not model"
    } else {
      ""
    };
    if reason != "" {
      findings.push(finding("scale-unchecked", "warn", rule.selector,
        "`" + rule.selector + "` (" + at + ") applies `" + declared + "`, but its targets were not checked for text: "
          + reason + "."));
    }
  }
  findings
}
