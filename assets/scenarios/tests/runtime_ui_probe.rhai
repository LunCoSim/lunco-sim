// UI test commands, as one windowed editor scene test.
//
// The Twin around this scene ships one interactive surface. The test finds its
// controls by element id and label, never by pixel: it types into a text field
// and chooses a select option through real pointer and key input, then reads
// the visible text back. Controls that cannot be pressed must fail with their
// own reason: an unknown id (`not-found`), a label two buttons share
// (`ambiguous`), a `display: none` button (`hidden`) and a button placed
// outside the surface (`unreachable`). Finally it lays the window out at four
// sizes and requires the cramped text and the two overlapping buttons, and
// nothing else among the working controls, to be reported as layout faults.
const TEST_KIND = "editor";

const TIMEOUT_TICKS = 3600;
const SURFACE = "probe-panel";
const SIZES = [[1280.0, 720.0], [1366.0, 768.0], [1920.0, 1080.0], [2560.0, 1440.0]];
const WORKING = ["probe-name", "probe-crop", "probe-twin-a", "probe-twin-b"];

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: [], required_inputs: [] }
}

// The listing, or an empty one while the command is refused.
fn inspect() {
    let result = cmd("InspectRuntimeUiNodes", #{ surface: SURFACE });
    if result.ok == true { result.data } else { #{ nodes: [], issues: [], window: (), error: result.error } }
}

fn node(view, id) {
    for row in view.nodes { if row.id == id { return row; } }
    ()
}

fn labelled(view, label) {
    for row in view.nodes { if row.label == label && row.role == "button" { return row; } }
    ()
}

fn form_field(name) {
    let form = cmd("InspectRuntimeUiForm", #{ form_id: "probe" });
    if form.ok != true { return (); }
    form.data.fields[name]
}

fn refusal(result) {
    if result.ok == true { return "accepted"; }
    let reason = result.error.to_string();
    let colon = reason.index_of(":");
    if colon < 0 { reason } else { reason.sub_string(0, colon) }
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
    this.waited += 1;
    if this.waited > TIMEOUT_TICKS {
        let view = inspect();
        this.finish("timed out in phase " + this.phase + "; nodes: "
            + view.nodes.map(|n| n.id + "/" + n.role + "/" + n.label + "=" + n.text + " " + n.visible).to_string()
            + "; issues: " + view.issues.map(|i| i.detail).to_string());
        return;
    }
    if this.phase == "setup" {
        let values = cmd("SetRuntimeUiFormValues", #{ form_id: "probe", values: #{ name: "", crop: "" } });
        let rows = cmd("SetRuntimeUiDataSource", #{ namespace: SURFACE, source: "crops",
            items: [#{ key: "wheat", label: "Wheat" }, #{ key: "barley", label: "Barley" }] });
        if values.ok != true || rows.ok != true { return; }
        this.advance("mount");
        return;
    }
    if this.phase == "mount" {
        let view = inspect();
        let field = node(view, "probe-name");
        // Buttons take their press callbacks a few frames after they mount.
        let ready = ["probe-twin-a", "probe-twin-b", "probe-hidden", "probe-far"]
            .all(|id| node(view, id) != () && node(view, id).role == "button");
        if field == () || !field.visible || !ready { return; }
        this.checks.push(t_true(field.role == "input", "a text field is listed as an input: " + field.role));
        this.checks.push(t_true(node(view, "probe-crop").role == "select", "a select is listed as a select"));
        for probe in [
            [#{ id: "no-such-control" }, "not-found", "an unknown id is not-found"],
            [#{ label: "Twin" }, "ambiguous", "a label two buttons share is ambiguous"],
            [#{ id: "probe-hidden" }, "hidden", "a display:none button is hidden"],
            [#{ id: "probe-far" }, "unreachable", "a button outside its surface is unreachable"],
        ] {
            let result = cmd("PressRuntimeUiNode", probe[0]);
            this.checks.push(t_true(refusal(result) == probe[1], probe[2] + ": " + result));
        }
        let mistyped = cmd("TypeRuntimeUiNode", #{ id: "probe-crop", text: "x" });
        this.checks.push(t_true(refusal(mistyped) == "not-found", "typing needs a text input, not a select: " + mistyped));
        let typed = cmd("TypeRuntimeUiNode", #{ id: "probe-name", text: "Rover 7" });
        this.checks.push(t_true(typed.ok == true, "a text field accepts typing by id: " + typed));
        this.advance("typing");
        return;
    }
    if this.phase == "typing" {
        let view = inspect();
        if form_field("name") != "Rover 7" || node(view, "probe-name").text != "Rover 7" { return; }
        this.checks.push(t_true(true, "typed characters reach the field and its visible text"));
        let opened = cmd("PressRuntimeUiNode", #{ id: "probe-crop" });
        this.checks.push(t_true(opened.ok == true, "a select can be pressed by id: " + opened));
        this.advance("open");
        return;
    }
    if this.phase == "open" {
        // The list lays its options out a frame after it opens.
        let option = labelled(inspect(), "Barley");
        if option == () || !option.visible { return; }
        let chosen = cmd("PressRuntimeUiNode", #{ label: "Barley" });
        this.checks.push(t_true(chosen.ok == true, "an open option can be pressed by label: " + chosen));
        this.advance("chosen");
        return;
    }
    if this.phase == "chosen" {
        // The label follows the stored value a frame later.
        if form_field("crop") != "barley" || !node(inspect(), "probe-crop").text.contains("Barley") { return; }
        this.checks.push(t_true(true, "the chosen option is stored and shown as the select's text"));
        this.advance("sizes");
        return;
    }
    if this.phase == "sizes" {
        if this.size >= SIZES.len() { this.finish(""); return; }
        let wanted = SIZES[this.size];
        if this.size_since == () {
            let set = cmd("SetWindowSize", #{ width: wanted[0], height: wanted[1] });
            if set.ok != true { this.finish("SetWindowSize was rejected: " + set); return; }
            this.size_since = this.waited;
            return;
        }
        let view = inspect();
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
