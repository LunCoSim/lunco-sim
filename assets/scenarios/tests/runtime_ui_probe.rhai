// UI test commands, as one windowed editor scene test.
//
// The Twin around this scene ships one interactive surface. The test finds its
// controls by element id and label, never by pixel: it types into a text field
// and chooses a select option through real pointer and key input, then reads
// the visible text back. A `<choice>` shows its options inline: pressing one
// stores its key; one that stores into a form the Twin never published raises
// a `form-missing` diagnostic until the form is published, and a choice with
// no rows shows its empty text. Controls that cannot be pressed must fail with their
// own reason: an unknown id (`not-found`), a label two buttons share
// (`ambiguous`), a `display: none` button (`hidden`) and a button placed
// outside the surface (`unreachable`). Finally it lays the window out at four
// sizes and requires the cramped text and the two overlapping buttons, and
// nothing else among the working controls, to be reported as layout faults.
// The window World serves the surface, so every wait counts its answers.
const TEST_KIND = "editor";

const TIMEOUT_ANSWERS = 900;
const SURFACE = "probe-panel";
const SIZES = [[1280.0, 720.0], [1366.0, 768.0], [1920.0, 1080.0], [2560.0, 1440.0]];
const WORKING = ["probe-name", "probe-crop", "probe-mode", "probe-lost", "probe-empty", "probe-twin-a", "probe-twin-b"];

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["GetDiagnostics"], required_inputs: [] }
}

// A window command's result, or () while it is pending.
fn ask(key, name, params) {
    let result = this.window_command(key, name, params);
    if result != () { this.waited += 1; }
    result
}

// Run `calls` of `[name, params]` in order, one answer at a time. () until all
// are answered, then their results.
fn ask_all(calls) {
    let request = calls[this.results.len()];
    let result = this.ask("step", request[0], request[1]);
    if result == () { return (); }
    this.results.push(result);
    if this.results.len() < calls.len() { return (); }
    let all = this.results;
    this.results = [];
    all
}

// The listing, or an empty one while the command is refused. () while the
// window has not answered.
fn inspect() {
    let result = this.ask("nodes", "InspectRuntimeUiNodes", #{ surface: SURFACE });
    if result == () { return (); }
    if result.ok == true {
        this.view = result.data;
    } else {
        this.view = #{ nodes: [], issues: [], window: (), error: result.error };
    }
    this.view
}

fn node(view, id) {
    for row in view.nodes { if row.id == id { return row; } }
    ()
}

fn labelled(view, label) {
    for row in view.nodes { if row.label == label && row.role == "button" { return row; } }
    ()
}

// A field of form `probe`, or () while the window has not answered or the form
// does not exist.
fn form_field(name) {
    let form = this.ask("form", "InspectRuntimeUiForm", #{ form_id: "probe" });
    if form == () || form.ok != true { return (); }
    form.data.fields[name]
}

fn refusal(result) {
    if result.ok == true { return "accepted"; }
    let reason = result.error.to_string();
    let colon = reason.index_of(":");
    if colon < 0 { reason } else { reason.sub_string(0, colon) }
}

fn form_missing() {
    for finding in query("GetDiagnostics", #{ scope: "runtime" }).diagnostics {
        if finding.code == "runtime-ui-form-missing" && finding.subject == SURFACE && finding.message.contains("`unpublished`") { return finding; }
    }
    ()
}

fn shows_text(view, text) {
    for row in view.nodes { if row.role == "text" && row.text == text && row.visible { return true; } }
    false
}

fn has_issue(view, kind, id) {
    for issue in view.issues { if issue.kind == kind && issue.id == id { return true; } }
    false
}

fn on_start(me, ctx) {
    this.phase = "setup";
    this.checks = [];
    this.waited = 0;
    this.size = 0;
    this.size_since = ();
    this.results = [];
    this.view = ();
}

fn advance(phase) {
    this.phase = phase;
    this.waited = 0;
}

fn finish(failure) {
    if failure != "" { this.checks.push(t_true(false, failure)); }
    this.phase = "done";
    report_verdict(this.checks, "RUNTIME UI PROBE", "RUNTIME_UI_PROBE");
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    if this.waited > TIMEOUT_ANSWERS {
        let detail = if this.view == () { "" } else {
            "; nodes: " + this.view.nodes.map(|n| n.id + "/" + n.role + "/" + n.label + "=" + n.text + " " + n.visible).to_string()
                + "; issues: " + this.view.issues.map(|i| i.detail).to_string()
        };
        this.finish("timed out in phase " + this.phase + detail);
        return;
    }
    if this.phase == "setup" {
        let done = this.ask_all([
            ["SetRuntimeUiFormValues", #{ form_id: "probe", values: #{ name: "", crop: "" } }],
            ["SetRuntimeUiDataSource", #{ namespace: SURFACE, source: "crops",
                items: [#{ key: "wheat", label: "Wheat" }, #{ key: "barley", label: "Barley" }] }],
            ["SetRuntimeUiDataSource", #{ namespace: SURFACE, source: "modes",
                items: [#{ key: "drip", label: "Drip" }, #{ key: "sprinkler", label: "Sprinkler" }] }],
            ["SetRuntimeUiDataSource", #{ namespace: SURFACE, source: "pump",
                items: [#{ key: "on", label: "On" }, #{ key: "off", label: "Off" }] }],
        ]);
        if done == () || done.some(|result| result.ok != true) { return; }
        this.advance("mount");
        return;
    }
    if this.phase == "mount" {
        let view = this.inspect();
        if view == () { return; }
        let field = node(view, "probe-name");
        // Buttons take their press callbacks a few frames after they mount.
        let ready = ["probe-twin-a", "probe-twin-b", "probe-hidden", "probe-far"]
            .all(|id| node(view, id) != () && node(view, id).role == "button");
        if field == () || !field.visible || !ready { return; }
        this.checks.push(t_true(field.role == "input", "a text field is listed as an input: " + field.role));
        this.checks.push(t_true(node(view, "probe-crop").role == "select", "a select is listed as a select"));
        this.advance("refusals");
        return;
    }
    if this.phase == "refusals" {
        let done = this.ask_all([
            ["PressRuntimeUiNode", #{ id: "no-such-control" }],
            ["PressRuntimeUiNode", #{ label: "Twin" }],
            ["PressRuntimeUiNode", #{ id: "probe-hidden" }],
            ["PressRuntimeUiNode", #{ id: "probe-far" }],
            ["TypeRuntimeUiNode", #{ id: "probe-crop", text: "x" }],
            ["TypeRuntimeUiNode", #{ id: "probe-name", text: "Rover 7" }],
        ]);
        if done == () { return; }
        let expected = [
            ["not-found", "an unknown id is not-found"],
            ["ambiguous", "a label two buttons share is ambiguous"],
            ["hidden", "a display:none button is hidden"],
            ["unreachable", "a button outside its surface is unreachable"],
            ["not-found", "typing needs a text input, not a select"],
        ];
        for i in 0..expected.len() {
            this.checks.push(t_true(refusal(done[i]) == expected[i][0], expected[i][1] + ": " + done[i]));
        }
        this.checks.push(t_true(done[5].ok == true, "a text field accepts typing by id: " + done[5]));
        this.advance("typing");
        return;
    }
    if this.phase == "typing" {
        let view = this.inspect();
        if view == () { return; }
        if node(view, "probe-name").text != "Rover 7" { return; }
        this.advance("typed");
        return;
    }
    if this.phase == "typed" {
        if this.form_field("name") != "Rover 7" { return; }
        this.checks.push(t_true(true, "typed characters reach the field and its visible text"));
        this.advance("press-select");
        return;
    }
    if this.phase == "press-select" {
        let opened = this.ask("press", "PressRuntimeUiNode", #{ id: "probe-crop" });
        if opened == () { return; }
        this.checks.push(t_true(opened.ok == true, "a select can be pressed by id: " + opened));
        this.advance("open");
        return;
    }
    if this.phase == "open" {
        // The list lays its options out a frame after it opens.
        let view = this.inspect();
        if view == () { return; }
        let option = labelled(view, "Barley");
        if option == () || !option.visible { return; }
        this.advance("choose");
        return;
    }
    if this.phase == "choose" {
        let chosen = this.ask("press", "PressRuntimeUiNode", #{ label: "Barley" });
        if chosen == () { return; }
        this.checks.push(t_true(chosen.ok == true, "an open option can be pressed by label: " + chosen));
        this.advance("chosen");
        return;
    }
    if this.phase == "chosen" {
        if this.form_field("crop") != "barley" { return; }
        this.phase = "chosen-shown";
        return;
    }
    if this.phase == "chosen-shown" {
        // The label follows the stored value a frame later.
        let view = this.inspect();
        if view == () || !node(view, "probe-crop").text.contains("Barley") { return; }
        this.checks.push(t_true(true, "the chosen option is stored and shown as the select's text"));
        this.advance("choice");
        return;
    }
    if this.phase == "choice" {
        let view = this.inspect();
        if view == () { return; }
        let drip = labelled(view, "Drip");
        let sprinkler = labelled(view, "Sprinkler");
        if drip == () || sprinkler == () || !sprinkler.visible || !shows_text(view, "No modes") { return; }
        this.checks.push(t_true(true, "a choice lists every option inline as a button, and an empty one shows its empty text"));
        this.advance("press-choice");
        return;
    }
    if this.phase == "press-choice" {
        let pressed = this.ask("press", "PressRuntimeUiNode", #{ label: "Sprinkler" });
        if pressed == () { return; }
        this.checks.push(t_true(pressed.ok == true, "a choice option can be pressed by label: " + pressed));
        this.advance("choice-chosen");
        return;
    }
    if this.phase == "choice-chosen" {
        if this.form_field("mode") != "sprinkler" { return; }
        this.checks.push(t_true(true, "pressing a choice option stores its key in the form"));
        this.checks.push(t_true(form_missing() == (), "no form-missing diagnostic before a lost choice"));
        this.advance("press-lost");
        return;
    }
    if this.phase == "press-lost" {
        let lost = this.ask("press", "PressRuntimeUiNode", #{ label: "Off" });
        if lost == () { return; }
        this.checks.push(t_true(lost.ok == true, "the option of a choice over an unpublished form can be pressed: " + lost));
        this.advance("missing");
        return;
    }
    if this.phase == "missing" {
        // The listing only counts the wait for the diagnostic.
        this.inspect();
        let finding = form_missing();
        if finding == () { return; }
        this.checks.push(t_true(finding.message.contains("probe-panel") && finding.message.contains("`pump`"),
            "a choice into an unpublished form names its surface and field: " + finding.message));
        this.advance("publish");
        return;
    }
    if this.phase == "publish" {
        let published = this.ask("publish", "SetRuntimeUiFormValues", #{ form_id: "unpublished", values: #{ pump: "" } });
        if published == () { return; }
        this.checks.push(t_true(published.ok == true, "the missing form can be published: " + published));
        this.advance("published");
        return;
    }
    if this.phase == "published" {
        this.inspect();
        if form_missing() != () { return; }
        this.checks.push(t_true(true, "publishing the form withdraws its form-missing diagnostic"));
        this.advance("sizes");
        return;
    }
    if this.phase == "sizes" {
        if this.size >= SIZES.len() { this.finish(""); return; }
        let wanted = SIZES[this.size];
        if this.size_since == () {
            let set = this.ask("size", "SetWindowSize", #{ width: wanted[0], height: wanted[1] });
            if set == () { return; }
            if set.ok != true { this.finish("SetWindowSize was rejected: " + set); return; }
            this.size_since = this.waited;
            return;
        }
        let view = this.inspect();
        if view == () { return; }
        let label = wanted[0].to_int() + "x" + wanted[1].to_int();
        let fits = view.window != () && (view.window[0] - wanted[0]).abs() < 1.0 && (view.window[1] - wanted[1]).abs() < 1.0;
        // Give the layout a few frames at the new size.
        if !fits || this.waited < this.size_since + 30 {
            if this.waited > this.size_since + 600 {
                this.checks.push(t_true(false, "the window did not reach " + label + ": " + view.window));
                this.size += 1;
                this.size_since = ();
            }
            return;
        }
        this.checks.push(t_true(has_issue(view, "clipped-text", "probe-cramped"),
            label + ": text that does not fit its box is reported"));
        this.checks.push(t_true(has_issue(view, "overlap", "probe-over-a") || has_issue(view, "overlap", "probe-over-b"),
            label + ": overlapping buttons are reported"));
        let false_faults = [];
        for issue in view.issues { if WORKING.contains(issue.id) { false_faults.push(issue.detail); } }
        this.checks.push(t_true(false_faults.is_empty(), label + ": working controls are not reported: " + false_faults));
        this.size += 1;
        this.size_since = ();
    }
}
