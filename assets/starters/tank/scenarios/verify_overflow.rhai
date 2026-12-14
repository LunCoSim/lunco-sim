// Verification `Starter::ClosedValveOverflowIsDetected`, the negative case.
// Closing the valve through the dashboard's own action must make the tank
// overflow, and the model must report it on `overflowing`. If this case passes
// with a model that never overflows, the check below is not testing anything,
// so it also requires the level to pass the brim.
const TANK = "/Starter/Tank";
const BRIM = 1.5;
const TIMEOUT_S = 60.0;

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
    this.closed = false;
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.elapsed += dt();
    if !this.closed {
        // Five presses close the valve from its 50 % start.
        for press in 0..5 { emit("runtime.ui.action", #{ action: "valve.close", parameters: #{} }); }
        this.closed = true;
        return;
    }
    let overflowing = output("overflowing");
    if overflowing != 1.0 && this.elapsed < TIMEOUT_S { return; }
    this.done = true;
    let level = output("level");
    report_verdict([
        t_true(output("outflow") == 0.0, "the closed valve passes no water"),
        t_true(output("spill") != () && output("spill") > 0.0, "water spills over the brim"),
        t_true(level != () && level > BRIM, "the level passes the brim: " + level),
        t_true(overflowing == 1.0, "the model reports the overflow"),
    ], "CLOSED VALVE OVERFLOW IS DETECTED", "STARTER_OVERFLOW");
}
