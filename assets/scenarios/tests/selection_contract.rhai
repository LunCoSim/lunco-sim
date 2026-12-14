// Selection contract gate. `SelectEntities` is the one selection command in
// every host: it replaces, extends, toggles or removes many entities at once,
// carries the edit-gizmo flag, and rejects an unknown id without changing the
// selection. Every change publishes one `selection.changed` event with the
// API ids in order, the primary id and the gizmo flag; a rejected command
// publishes nothing.
const TEST_KIND = "headless";
const ROOT = "/SelectionContract";
const UNKNOWN_ID = 987654321;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["InspectSelection"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.done = false;
    this.elapsed = 0.0;
    this.step = 0;
    this.events = [];
    this.checks = [];
}

fn on_event(me, evt, ctx) {
    if evt.name == "selection.changed" { this.events.push(evt.value); }
}

fn select(ids, intent, gizmo) {
    cmd("SelectEntities", #{ entity_ids: ids, intent: intent, gizmo: gizmo })
}

fn same(actual, expected) {
    if actual.len() != expected.len() { return false; }
    for i in 0..expected.len() {
        if actual[i] != expected[i] { return false; }
    }
    true
}

// Check the selection and the events published since the previous step.
// Rhai passes arrays by value, so the extended checks are returned.
fn observe(checks, events, label, ids, gizmo, expect_event) {
    let selection = query("InspectSelection", #{});
    checks.push(t_true(same(selection.selected, ids), label + ": selection is " + ids));
    checks.push(t_true(selection.gizmo == gizmo, label + ": gizmo is " + gizmo));
    if expect_event {
        checks.push(t_true(events.len() == 1, label + ": one selection.changed event"));
        if events.len() == 1 {
            let event = events[0];
            checks.push(t_true(same(event.selected, ids), label + ": event lists the selection"));
            checks.push(t_true(event.gizmo == gizmo, label + ": event carries the gizmo flag"));
            if ids.len() == 0 {
                checks.push(t_true(!event.contains("primary"), label + ": empty selection has no primary"));
            } else {
                checks.push(t_true(event.primary == ids[ids.len() - 1], label + ": event primary is the last id"));
            }
        }
    } else {
        checks.push(t_true(events.len() == 0, label + ": no selection.changed event"));
    }
    checks
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.elapsed += dt();
    let a = find_path(ROOT + "/A");
    let b = find_path(ROOT + "/B");
    if a < 0 || b < 0 {
        if this.elapsed > 30.0 {
            this.done = true;
            report_verdict([t_true(false, "selection targets were projected")],
                "Selection contract", "SELECTION_CONTRACT");
        }
        return;
    }
    // One step per tick, so each step's event is observed on its own.
    let events = this.events;
    this.events = [];
    let checks = this.checks;
    switch this.step {
        0 => {
            let result = select([a, b], "Replace", true);
            checks.push(t_true(result.ok, "Replace with two ids is applied"));
        }
        1 => {
            checks = observe(checks, events, "Replace", [a, b], true, true);
            let result = select([a], "Toggle", true);
            checks.push(t_true(result.ok, "Toggle is applied"));
        }
        2 => {
            checks = observe(checks, events, "Toggle", [b], true, true);
            let result = select([a, UNKNOWN_ID], "Extend", true);
            checks.push(t_true(!result.ok && result.error.contains("987654321"),
                "an unknown id rejects the command and names the id"));
        }
        3 => {
            checks = observe(checks, events, "Rejected Extend", [b], true, false);
            let result = select([], "Remove", true);
            checks.push(t_true(!result.ok, "Remove without ids is rejected"));
        }
        4 => {
            checks = observe(checks, events, "Rejected Remove", [b], true, false);
            let result = select([a], "Extend", false);
            checks.push(t_true(result.ok, "Extend without the gizmo is applied"));
        }
        5 => {
            checks = observe(checks, events, "Extend", [b, a], false, true);
            let result = select([b], "Remove", true);
            checks.push(t_true(result.ok, "Remove is applied"));
        }
        6 => {
            checks = observe(checks, events, "Remove", [a], true, true);
            let result = select([], "Replace", false);
            checks.push(t_true(result.ok, "Replace with no ids clears"));
        }
        7 => {
            checks = observe(checks, events, "Clear", [], false, true);
            this.done = true;
            report_verdict(checks, "Selection contract", "SELECTION_CONTRACT");
        }
    }
    this.checks = checks;
    this.step += 1;
}
