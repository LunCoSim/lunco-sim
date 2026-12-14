// Runtime UI stylesheet rules. Rust supplies each rule's selector and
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

fn lint_runtime_ui(facts) {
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
