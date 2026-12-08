// Perspective help acceptance: every application perspective carries a
// control reference, F1 and the OpenPerspectiveHelp command open help for the
// active perspective, Escape closes it, and a Twin task without a registered
// reference is reported as such.
// @timing presentation
const TEST_KIND = "editor";
fn simulation_dependencies(me, ctx) {
    #{modelica_entities: [], entity_reads: [], entity_writes: [], query_reads: ["InspectWorkbench", "InspectInputBindings"], required_inputs: []}
}
fn workbench() { query("InspectWorkbench") }
fn bindings() { query("InspectInputBindings") }
fn perspective(state, id) {
    for item in state.perspectives { if item.id == id { return item; } }
    ()
}
fn binding(entries, id) { for entry in entries { if entry.id == id { return entry; } } () }
fn record(state, condition, label) {
    state.checks.push(t_true(condition, label));
    if !condition { state.failure = label; }
    state
}
fn finish(state, failure) {
    if state.done { return state; }
    if failure != "" { state.checks.push(t_true(false, failure)); }
    state.done = true;
    report_verdict(state.checks, "Perspective help", "PERSPECTIVE_HELP");
    state
}
fn valid(me) { this.failure == "" }
fn ready(me) {
    let state = workbench();
    state != () && !state.preparing && state.error == () && state.active_perspective != ()
        && perspective(state, "editor") != () && perspective(state, "systems") != ()
        && perspective(state, "input_settings") != ()
}
fn inspect_coverage(me) {
    let state = workbench();
    let missing = [];
    for item in state.perspectives {
        if !item.id.starts_with("twin/") && !item.help { missing.push(item.id); }
    }
    this = record(this, missing.len() == 0, `every application perspective registers a control reference (missing: ${missing})`);
    let shortcut = binding(bindings().global_commands, "workbench.help");
    this = record(this, shortcut != () && shortcut.command == "OpenPerspectiveHelp" && shortcut.keys.contains("F1"),
        "F1 is the default shortcut for the active perspective's help");
    this.active = state.active_perspective;
}
fn press_f1(me) { input_key_press("F1"); }
fn release_f1(me) { input_key_release("F1"); }
fn help_open_for_active(me) { workbench().help_open == this.active }
fn inspect_f1(me) {
    this = record(this, workbench().help_open == this.active, "native F1 opens help for the active perspective");
    print("PERSPECTIVE_HELP_CAPTURE:popup");
}
fn press_escape(me) { input_key_press("Escape"); }
fn release_escape(me) { input_key_release("Escape"); }
fn help_closed(me) { workbench().help_open == () }
fn open_by_command(me) {
    this = record(this, true, "Escape closes the help popup");
    let result = cmd("OpenPerspectiveHelp", #{});
    if !result.ok { this = record(this, false, "OpenPerspectiveHelp: " + result.error); }
}
fn inspect_command(me) {
    this = record(this, workbench().help_open == this.active, "the OpenPerspectiveHelp command opens the same help");
    cmd("OpenTwin", #{path: this.twin});
}
fn twin_ready(me) {
    let state = workbench();
    !state.preparing && perspective(state, "twin/power-study") != ()
}
fn inspect_twin(me) {
    let task = perspective(workbench(), "twin/power-study");
    this = record(this, !task.help && task.description != "",
        "a Twin task without a registered reference is reported as such and keeps its description");
    this = finish(this, "");
}
fn timeout(me) { this = finish(this, "perspective help behavior tree timed out"); }
fn on_start(me, ctx) {
    this.done = false; this.failure = ""; this.checks = []; this.active = ();
    this.twin = ctx.twin;
    subscribe("TASK_FAILED");
}
fn on_event(me, event, ctx) { if event.name == "TASK_FAILED" { this = finish(this, "perspective help task failed: " + this.failure); } }
fn on_stop(me, ctx) { if !this.done { this = finish(this, "perspective help behavior tree stopped before its verdict"); } }
fn task(me, ctx) {
    par_race([
        seq([
            wait_until(Fn("ready")), once(Fn("inspect_coverage")), check(Fn("valid")),
            once(Fn("press_f1")), wait(0.05), once(Fn("release_f1")), wait_until(Fn("help_open_for_active")),
            once(Fn("inspect_f1")), check(Fn("valid")), wait(1.0),
            once(Fn("press_escape")), wait(0.05), once(Fn("release_escape")), wait_until(Fn("help_closed")),
            once(Fn("open_by_command")), check(Fn("valid")), wait_until(Fn("help_open_for_active")),
            once(Fn("inspect_command")), check(Fn("valid")),
            wait_until(Fn("twin_ready")), once(Fn("inspect_twin")),
        ]),
        seq([wait(60.0), once(Fn("timeout"))]),
    ])
}
