// A model opened in one perspective lives in that perspective's dock. Opening
// the same file again from Lunica shows its existing view there instead of
// leaving Lunica without it.
// The workbench is served by the window World: each check requests a fresh
// InspectWorkbench snapshot and reads it once the answer arrives.
// @timing presentation
const TEST_KIND = "editor";
const MODEL = "lunco://models/CraterWorks.mo";
const VIEW_KIND = "modelica_model_view";

fn simulation_dependencies(me, ctx) {
    #{modelica_entities: [], entity_reads: [], entity_writes: [], query_reads: [], required_inputs: []}
}
// True once a new snapshot is in `this.wb`; false while the request is pending.
fn refresh(state) {
    if state.request == () {
        state.request = request_query("InspectWorkbench", #{});
        return [state, false];
    }
    let answer = query_answer(state.request);
    if answer.status == "pending" { return [state, false]; }
    state.request = ();
    state.wb = answer.data;
    [state, state.wb != ()]
}
fn shows_view(state) { state != () && state.docked_panels.contains(VIEW_KIND) }
fn must_cmd(name, params) {
    let result = cmd(name, params);
    if result == () || !result.ok { throw name + " failed: " + result.to_string(); }
    result
}
fn record(state, condition, label) {
    state.checks.push(t_true(condition, label));
    state
}
fn finish(state, failure) {
    if state.done { return state; }
    if failure != "" { state.checks.push(t_true(false, failure)); }
    state.done = true;
    report_verdict(state.checks, "MODELICA VIEW ACROSS PERSPECTIVES", "MODELICA_VIEW_ACROSS_PERSPECTIVES");
    state
}

fn ready(me) {
    let polled = refresh(this); this = polled[0];
    polled[1] && this.wb.perspectives.len() > 0
}
fn open_in_build(me) {
    must_cmd("ActivatePerspective", #{id: "rover_build"});
    must_cmd("OpenFile", #{path: MODEL});
    this.waiting_for = "the model view in Build";
}
fn build_shows_view(me) {
    let polled = refresh(this); this = polled[0];
    polled[1] && this.wb.active_perspective == "rover_build" && shows_view(this.wb)
}
fn switch_to_lunica(me) {
    this = record(this, true, "Build shows the model view it opened");
    must_cmd("ActivatePerspective", #{id: "modelica_analyze"});
    this.waiting_for = "Lunica";
}
fn lunica_active(me) {
    let polled = refresh(this); this = polled[0];
    polled[1] && this.wb.active_perspective == "modelica_analyze"
}
fn reopen_in_lunica(me) {
    // Each perspective keeps its own dock: the Build tab does not move.
    this = record(this, !shows_view(this.wb), "Lunica starts without Build's model tab");
    must_cmd("OpenFile", #{path: MODEL});
    this.waiting_for = "the reopened model view in Lunica";
}
fn lunica_shows_view(me) {
    let polled = refresh(this); this = polled[0];
    polled[1] && shows_view(this.wb)
}
fn verify(me) {
    this = record(this, this.wb.active_perspective == "modelica_analyze",
        "reopening the model shows its view in Lunica");
    this = finish(this, "");
}
fn timeout(me) { this = finish(this, "timed out waiting for " + this.waiting_for); }

fn on_start(me, ctx) {
    this.done = false; this.checks = []; this.waiting_for = "the mounted workbench";
    this.request = (); this.wb = ();
    subscribe("TASK_FAILED");
}
fn on_event(me, event, ctx) {
    if event.name == "TASK_FAILED" { this = finish(this, "behavior tree task failed while waiting for " + this.waiting_for); }
}
fn on_stop(me, ctx) {
    if !this.done { this = finish(this, "stopped before its verdict while waiting for " + this.waiting_for); }
}
fn task(me, ctx) {
    par_race([
        seq([
            wait_until(Fn("ready")), once(Fn("open_in_build")),
            wait_until(Fn("build_shows_view")), once(Fn("switch_to_lunica")),
            wait_until(Fn("lunica_active")), wait(1.0), once(Fn("reopen_in_lunica")),
            wait_until(Fn("lunica_shows_view")), once(Fn("verify")),
        ]),
        seq([wait(60.0), once(Fn("timeout"))]),
    ])
}
