// @timing presentation
// A scene with a program that failed, as one windowed editor scene test.
//
// `/World/Weather` asks for a channel its file does not have and is refused.
// The window must finish loading, draw the scene, and name the program and the
// reason once in Recent Events. This scenario must start. The negative cases:
// the script below the refused prim stays idle, because readiness policy holds
// that prim, and the sound dataset beside it is not reported.
const TEST_KIND = "editor";
// Waits are counted in Recent Events answers, one per window frame.
const MAX_ANSWERS = 600;
const SETTLED_ANSWERS = 30;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["GetReadiness", "ReadRecentEvents"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.answers = 0;
    this.drawn = 0;
    this.done = false;
    this.held_ran = false;
    subscribe("failed_program.held_ran");
}

fn on_event(me, evt, ctx) {
    if evt.name == "failed_program.held_ran" { this.held_ran = true; }
}

fn on_tick(me, ctx) {
    if this.done { return; }
    let recent = this.window_query("recent", "ReadRecentEvents", #{});
    if recent == () { return; }
    if recent.ok == false { throw "ReadRecentEvents failed: " + recent.to_string(); }
    this.answers += 1;
    let readiness = query("GetReadiness");
    if !readiness.preparation_held && readiness.presentation.len() == 0 { this.drawn += 1; }
    if this.drawn < SETTLED_ANSWERS && this.answers < MAX_ANSWERS { return; }
    this.done = true;
    let named = [];
    let others = [];
    for event in recent.events {
        if event.level != "error" { continue; }
        if event.message.contains("/World/Weather") { named.push(event.message); }
        else { others.push(event.message); }
    }
    let failed = readiness.pending.filter(|item| item.kind == "program_failed");
    report_verdict([
        t_true(this.drawn >= SETTLED_ANSWERS, "the window finishes loading: " + readiness),
        t_true(named.len() == 1 && named[0].contains("depth"),
            "Recent Events name the failed program and the missing channel once: " + named),
        t_true(others.len() == 0, "nothing else is reported as failed: " + others),
        t_true(failed.len() == 1 && failed[0].action == "hold_entity" && failed[0].label.contains("depth"),
            "readiness still holds the failed program: " + readiness.pending),
        t_true(!this.held_ran, "the script below the failed program stays idle"),
    ], "FAILED PROGRAM", "FAILED_PROGRAM");
}
