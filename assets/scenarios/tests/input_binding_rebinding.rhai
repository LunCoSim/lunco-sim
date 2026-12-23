// @timing presentation
const TEST_KIND = "editor";
// `input_binding` and `input_hint` follow a rebinding made in the window.
// Run it in the GUI with `RunScenarioAsset`.
fn simulation_dependencies(me, ctx) {
    #{modelica_entities: [], entity_reads: [], entity_writes: [], query_reads: [], required_inputs: []}
}
fn finish(state) {
    if state.done { return state; }
    state.done = true;
    report_verdict(state.checks, "Input binding rebinding", "INPUT_BINDING_REBINDING"); state
}
fn defaults_ready(me) { input_binding("forward") != () && input_binding("backward") != () }
fn rebind(me) {
    this.backward = input_binding("backward");
    this.checks.push(t_true(input_binding("forward") != "I", "forward does not start on the key the test assigns"));
    cmd("SetInputIntentBinding", #{intent: "forward", keys: ["KeyI"]});
}
fn rebound(me) { input_binding("forward") == "I" }
fn inspect_rebound(me) {
    this.checks.push(t_true(input_hint("forward") == "I", "input_binding and input_hint show the new key"));
    this.checks.push(t_true(input_binding("backward") == this.backward, "other actions keep their application default"));
    cmd("SetInputIntentBinding", #{intent: "forward", keys: []});
}
fn unbound(me) { input_binding("forward") == () }
fn inspect_unbound(me) {
    this.checks.push(t_true(input_hint("forward") == "unbound", "an unbound action has no key"));
    this = finish(this);
}
fn timeout(me) {
    this.checks.push(t_true(false, "input_binding never followed the rebinding; forward is " + input_binding("forward")));
    this = finish(this);
}
fn on_start(me, ctx) { this.done = false; this.checks = []; this.backward = (); }
fn on_stop(me, ctx) {
    if !this.done { this.checks.push(t_true(false, "stopped before its verdict")); this = finish(this); }
}
fn task(me, ctx) {
    par_race([
        seq([
            wait_until(Fn("defaults_ready")), once(Fn("rebind")), wait_until(Fn("rebound")), once(Fn("inspect_rebound")),
            wait_until(Fn("unbound")), once(Fn("inspect_unbound")),
        ]),
        seq([wait(20.0), once(Fn("timeout"))]),
    ])
}
