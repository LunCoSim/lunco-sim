// The outcome of a window command reaches the script that sent it, as one
// windowed editor scene test.
//
// The Twin around this scene declares the `plots` data source of the
// `plot-table` surface, keyed by `key`. The script sends each command once with
// `cmd()` and waits for the `command_settled` event instead of polling. A
// publication of one keyed row is announced as applied. Negative cases: one
// row whose key is empty, and a source the surface does not declare, are each
// announced with the window's reason, which `command_result` holds too.
const TEST_KIND = "editor";

const SURFACE = "plot-table";
// Answers of the window, not ticks.
const TIMEOUT_ANSWERS = 1800;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["GetReadiness", "ReadExposures"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.checks = [];
    this.settled = ();
    subscribe("command_settled");
}

// Keep the outcome event of the command `settles` waits for.
fn on_event(me, evt, ctx) {
    if evt.name == "command_settled" && "awaited" in this && evt.value.id == this.awaited { this.settled = evt.value; }
}

fn publication(source, items) { #{ namespace: SURFACE, source: source, items: items, merge: false } }

// Send a window command once and wait for the event that announces its
// outcome. An empty `reason` expects success; another one a refusal that
// carries it, in the event and in `command_result`.
fn settles(name, params, reason) {
    seq([
        once(|m| {
            this.settled = ();
            let issued = cmd(name, params);
            this.awaited = issued.id;
            this.checks.push(t_true(issued.status == "pending", name + " answers on a later update: " + issued));
        }),
        wait_until(|m| this.settled != () || this.window_overdue(TIMEOUT_ANSWERS)),
        once(|m| {
            let event = this.settled;
            let result = command_result(this.awaited);
            let expected = if event == () { false }
                else if reason == "" { event.ok == true && event.status == "applied" && result.ok == true }
                else { event.ok == false && event.error.contains(reason) && result.ok != true && result.error.contains(reason) };
            let ok = expected && event.command == name && event.status == result.status;
            this.checks.push(t_true(ok, name + " " + params + " announces its outcome: " + event + ", read back as " + result));
        }),
    ])
}

fn task(me, ctx) {
    seq([
        wait_until(|m| query("GetReadiness").ready),
        // The window accepts the source once it has read the Twin's surfaces.
        wait_until(|m| {
            let accepted = this.window_command("ready", "SetRuntimeUiDataSource", publication("plots", []));
            (accepted != () && accepted.ok == true) || this.window_overdue(TIMEOUT_ANSWERS)
        }),
        settles("SetRuntimeUiDataSource", publication("plots", [#{ key: "p1", name: "Plot 1" }]), ""),
        settles("SetRuntimeUiDataSource", publication("plots", [#{ key: "", name: "Plot 2" }]), "missing its non-empty `key` key"),
        settles("SetRuntimeUiDataSource", publication("no_such_source", [#{ key: "p1", name: "Plot 1" }]), "is not a declared data source"),
        once(|m| report_verdict(this.checks, "ROUTED COMMAND OUTCOME", "ROUTED_COMMAND_OUTCOME")),
    ])
}
