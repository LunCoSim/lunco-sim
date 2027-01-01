// The numbers that vent_plume.wesl draws, against the model's relations worked out by hand.
const SCENE = "/VentPlumeTest/";

fn simulation_dependencies(me, ctx) {
    let models = [];
    for vent in ["Wind", "Hull", "Dry", "Shut"] { models.push(find_path(SCENE + vent + "/Plume")); }
    #{ modelica_entities: models, entity_reads: models, entity_writes: [], query_reads: ["ReadPorts"], required_inputs: [] }
}

fn on_start(me, ctx) { this.checks = []; }

fn within(vent, port, least, most, what) {
    let value = get(find_path(SCENE + vent + "/Plume"), port);
    this.checks.push(t_true(value != () && value >= least && value <= most, what + ": " + value + ", expected " + least + " to " + most));
}

fn on_tick(me, ctx) {
    // The valves open in 0.4 s; by 10 s the flow is full.
    if this.checks.len() > 0 || clock_snapshot().world_sim_s < 10.0 { return; }
    // 20 kg/s at 250 m/s into air of 1.196 kg/m3 that passes at 5 m/s: sqrt(5000/(1.196*25)) = 12.93 m.
    this.within("Wind", "bend_m", 12.85, 13.0, "bend in a wind of 5 m/s, m");
    // 9.8 g of water in a cubic metre of mix, in drops of 2 um: 1.5*9.8/2 = 7.4 per metre.
    this.within("Wind", "fog_per_m", 7.2, 7.5, "light lost in a metre of fog");
    this.within("Wind", "thin", 0.01, 0.1, "share of gas where the fog ends");
    this.within("Wind", "lee_x", 0.999, 1.0, "the plume leans with the wind");
    // On a hull that falls tail first the air passes from the tail to the nose, which is X of the vent; the 3 m/s across
    // the hull is its Z. 60 kg/s against 90 m/s: sqrt(15000/(1.196*8109)) = 1.244 m.
    this.within("Hull", "bend_m", 1.23, 1.26, "bend at 90 m/s, m");
    this.within("Hull", "lee_x", 0.999, 1.0, "the plume leans to the nose");
    this.within("Hull", "lee_z", 0.032, 0.034, "and a little across the hull");
    this.within("Hull", "sweep_per_m2", 5.6, 5.7, "air that the stream brings, 1/m2");
    this.within("Dry", "fog_per_m", 0.0, 0.0, "fog in dry air");
    this.within("Shut", "fog_per_m", 0.0, 0.0, "fog at a closed vent");
    report_verdict(this.checks, "VENT PLUME", "VENT_PLUME");
}
