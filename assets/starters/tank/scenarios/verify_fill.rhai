// Verification `Starter::TankFollowsRecordedInflow`. With the valve half open,
// the recorded inflow must raise the level from its start without overflowing.
const TANK = "/Starter/Tank";
const RUN_S = 30.0;
const LEVEL0 = 0.5;

fn simulation_dependencies(me, ctx) {
    let tank = find_path(TANK);
    #{ modelica_entities: [tank], entity_reads: [tank], entity_writes: [],
       query_reads: ["ReadPorts"], required_inputs: [] }
}

fn output(name) {
    let record = query("ReadPorts", #{ api_id: find_path(TANK), port_names: [name] });
    if record == () || record.ports == () { return (); }
    for port in record.ports {
        if port.name == name && port.direction == "out" { return port.value; }
    }
    ()
}

fn on_start(me, ctx) {
    this.done = false;
    this.elapsed = 0.0;
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.elapsed += dt();
    if this.elapsed < RUN_S { return; }
    this.done = true;
    let level = output("level");
    let outflow = output("outflow");
    let overflowing = output("overflowing");
    report_verdict([
        t_true(level != () && level > LEVEL0, "the recorded inflow raises the level: " + level),
        t_true(outflow != () && outflow > 0.0, "the half-open valve drains: " + outflow),
        t_true(overflowing == 0.0, "the tank does not overflow: " + overflowing),
    ], "TANK FOLLOWS RECORDED INFLOW", "STARTER_FILL");
}
