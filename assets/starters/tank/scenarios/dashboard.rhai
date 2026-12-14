// The dashboard's valve buttons. Each press moves the Tank's `valve` input by
// 10 %; the dashboard reads the opening back from that port. No physics here:
// the Tank model owns the level, this script only sets an input.
const TANK = "/Starter/Tank";
const STEP = 0.1;

fn simulation_dependencies(me, ctx) {
    let tank = find_path(TANK);
    #{ modelica_entities: [tank], entity_reads: [], entity_writes: [tank],
       query_reads: [], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.valve = 0.5;   // Tank.mo's default opening
    subscribe("runtime.ui.action");
}

fn on_event(me, evt, ctx) {
    if evt.name != "runtime.ui.action" { return; }
    let action = evt.value.action;
    if action != "valve.open" && action != "valve.close" { return; }
    let step = if action == "valve.open" { STEP } else { -STEP };
    this.valve = (this.valve + step).max(0.0).min(1.0);
    let result = cmd("SetPorts", #{ target: find_path(TANK), writes: [["valve", this.valve]] });
    if result.ok == false { recent_event("Tank valve: " + result.error, "warning"); }
}
