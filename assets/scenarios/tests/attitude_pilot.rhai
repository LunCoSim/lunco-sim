// A ship turned by its autopilot: by flaps in gusty air, by gas jets in space. Negative cases: a ship whose flaps are
// stuck tips over, one in space without jets does not turn, and a jet whose valve is shut lets out no gas.
const ROOT = "/AttitudePilot/";
const END_TICKS = 3780;      // 63 s: the example runs for 60 s

fn simulation_dependencies(me, ctx) {
    let models = ["Example", "Pilot", "Ship/Jet/Gas", "Ship/ShutJet/Gas"].map(|m| find_path("/AttitudePilot/" + m));
    #{ modelica_entities: models, entity_reads: models, entity_writes: [models[1]], query_reads: [], required_inputs: [] }
}

fn on_start(me, ctx) { this.ticks = 0; this.done = false; this.most = 0.0; this.shut = 0.0; this.blown = 0; this.agree = true; }

fn at(model, port) { get(find_path(ROOT + model), port) }

fn on_tick(me, ctx) {
    if this.done { return; }
    this.ticks += 1;
    // After 2 s the path asks for a turn of 30 degrees about the nose.
    if this.ticks == 120 { write_ports(find_path(ROOT + "Pilot"), [["back_x", 0.5], ["back_z", 0.866025]]); }
    let flow = at("Ship/Jet/Gas", "flow_kgs"); let shut = at("Ship/ShutJet/Gas", "flow_kgs");
    if flow == () || shut == () { return; }
    if flow > this.most { this.most = flow; }
    if shut > this.shut { this.shut = shut; }
    if flow > 1.0 { this.blown += 1; }
    if this.ticks < END_TICKS { return; }
    this.done = true;
    let held = at("Example", "held_deg"); let lost = at("Example", "lost_deg"); let space = at("Example", "space_held_deg"); let adrift = at("Example", "adrift_deg");
    let gas = at("Pilot", "gas_used_kg"); let left = abs(at("Pilot", "roll_deg"));
    report_verdict([
        t_true(held > 0.1 && held < 5.0, "flaps hold the ship in gusts within 5 degrees: " + held),
        t_true(lost > 45.0, "with stuck flaps it tips over: " + lost),
        t_true(space < 1.5, "gas jets hold the ship through a turn in space: " + space),
        t_true(adrift > 40.0, "without jets it does not turn: " + adrift + " degrees off"),
        t_true(left < 1.5, "a sudden turn of 30 degrees ends within the dead band: " + left),
        t_true(gas > 1.0 && gas < 500.0, "it costs gas: " + gas + " kg"),
        t_true(abs(this.most / 11.33 - 1.0) < 0.05, "an open jet lets out thrust over specific impulse, 11.3 kg/s: " + this.most),
        t_true(this.blown < END_TICKS / 2, "it blows in pulses, " + this.blown + " ticks"),
        t_true(this.shut < 1.0e-9, "a shut jet lets out nothing: " + this.shut)
    ], "ATTITUDE PILOT", "ATTITUDE PILOT");
}
