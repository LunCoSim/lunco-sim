// The sum of loads, the flame's shape and the attitude thrusters of the library, against numbers worked out by hand.
// Negative cases: thrusters that nothing is asked of stay shut, and a flame far above the ground does not spread on it.
const ROOT = "/StageFlameAndLoads/";
fn programs() { ["Loads", "Sea", "Space", "Push", "Touch", "Roll", "Rest"] }
const VALVES = ["up1", "up2", "up3", "up4", "low1", "low2", "low3", "low4", "roll_plus", "roll_minus"];

fn simulation_dependencies(me, ctx) {
    let models = programs().map(|m| find_path("/StageFlameAndLoads/" + m));
    #{ modelica_entities: models, entity_reads: models, entity_writes: [models[1]], query_reads: ["ReadPorts"], required_inputs: [] }
}
fn on_start(me, ctx) { this.ticks = 0; this.checks = []; this.done = false; this.most = 0.0; this.least = 1.0; }

fn at(program, names) { port_map(find_path(ROOT + program), names) }
fn near(value, expected, share, what) {
    if value == () { return t_true(false, what + " is not reported"); }
    t_true(abs(value - expected) <= share * max(1.0e-3, abs(expected)), what + ": " + value + ", expected " + expected)
}
/// The valves that are open and no others.
fn open_ones(program, wanted) {
    let v = at(program, VALVES);
    let out = [];
    for name in VALVES {
        let share = v[name];
        let open = wanted.contains(name);
        out.push(t_true(share != () && (if open { share > 0.95 } else { share < 1.0e-6 }), program + ": " + name + (if open { " is open: " } else { " is shut: " }) + share));
    }
    out
}

fn steady() {
    // The body is turned 90 degrees about Z: its +Y points to the world's -X and its +X to the world's +Y.
    let l = at("Loads", ["force_x", "force_y", "force_z", "torque_x", "torque_y", "torque_z", "load_factor"]);
    let sea = at("Sea", ["throttle", "exit_pa", "exit_k", "exit_mps", "pressure_ratio", "jet_mach", "widen", "radius_m", "cell_m", "core_m", "length_m", "splash_m", "spread_deg", "burn_off"]);
    let space = at("Space", ["throttle", "pressure_ratio", "fan_power", "veil_m", "shock_m", "barrel_m", "splash_m"]);
    let out = [
        near(l.force_x, -1000.0, 1.0e-6, "push along the nose, world X, N"), near(l.force_y, 500.0, 1.0e-6, "air, world Y, N"), near(l.force_z, 200.0, 1.0e-6, "contact, world Z, N"),
        near(l.torque_x, 7.0, 1.0e-6, "torque of the air, world X, N.m"), near(l.torque_y, 10.0, 1.0e-6, "torque about the body's X, N.m"), near(l.torque_z, 0.0, 1.0e-6, "no torque about Z, N.m"),
        near(l.load_factor, 1135.7817 / 980.665, 1.0e-6, "load of 100 kg, g"),
        // Gamma 1.2 and Mach 4: 1 + 0.1*16 = 2.6, so the exit has 1/2.6^6 of 300 bar and 1/2.6 of 3600 K.
        near(sea.throttle, 1.0, 1.0e-6, "four engines at their sea-level thrust"), near(sea.exit_pa, 3.0e7 / 308.915776, 1.0e-6, "pressure at the exit, Pa"),
        near(sea.exit_k, 1384.6154, 1.0e-6, "temperature there, K"), near(sea.exit_mps, 4.0 * sqrt(1.2 * 370.0 * 1384.6154), 1.0e-6, "speed there, m/s"),
        near(sea.pressure_ratio, 0.958439, 1.0e-5, "against the air"), near(sea.jet_mach, 3.977022, 1.0e-5, "Mach number in the air"), near(sea.widen, 0.983561, 1.0e-5, "the air squeezes the jet"),
        near(sea.radius_m, 0.6 * 2.0 * 0.983561, 1.0e-5, "four jets merged, m"), near(sea.cell_m, 1.306 * 1.2 * 0.983561 * sqrt(3.977022 * 3.977022 - 1.0), 1.0e-5, "shock diamonds, m"),
        near(sea.core_m, 2.0 * 1.180274 * (4.2 + 1.1 * 3.977022 * 3.977022), 1.0e-5, "supersonic core, m"), near(sea.splash_m, 0.5 * (1.3 * 50.98398 - 20.0), 1.0e-5, "flame over the ground 20 m below, m"),
        t_true(sea.spread_deg < 0.0 && sea.spread_deg > -1.0, "the edge turns inwards a little: " + sea.spread_deg), near(sea.burn_off, 0.0, 1.0, "nothing burns off while the engines burn"),
        near(space.throttle, 1.0, 1.0e-6, "the vacuum thrust is the same throttle"), t_true(space.pressure_ratio > 1.0e5, "no air squeezes the jet in space: " + space.pressure_ratio),
        near(space.fan_power, 3.84, 1.0e-6, "the fan's power"), near(space.veil_m, 12.81018, 1.0e-5, "light that the grains stop, m"),
        near(space.barrel_m, 0.4 * space.shock_m, 1.0e-6, "barrel against shock, m"), near(space.splash_m, 0.0, 1.0e-6, "no flame on ground far below, m"),
    ];
    // A torque about the hull's +X pushes its top to +Z and its foot to -Z: gas leaves the other way.
    out += open_ones("Push", ["up3", "up4", "low1", "low2"]);
    out += open_ones("Roll", ["roll_plus"]);
    out += open_ones("Rest", []);
    out.push(near(at("Push", ["thruster_n"]).thruster_n, 500.0, 1.0e-6, "thrust of one thruster, N"));
    out
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.ticks += 1;
    if this.ticks > 60 {
        let share = at("Touch", ["up3"]).up3;
        if share != () { this.most = max(this.most, share); this.least = min(this.least, share); }
    }
    if this.ticks == 120 {
        this.checks += steady();
        // The engines stop.
        let reply = write_ports(find_path(ROOT + "Sea"), [["engines", 0.0], ["thrust_n", 0.0]]);
        this.checks.push(t_true(reply.ok == true, "the engines are told to stop: " + reply));
    }
    if this.ticks == 132 {
        let off = at("Sea", ["burn_off", "glow", "splash_m"]);
        this.checks += [t_true(off.burn_off != () && off.burn_off > 0.9 && off.burn_off < 1.0, "gas left in the engines burns: " + off.burn_off), near(off.glow, 0.0, 1.0e-6, "no light of the exit"), near(off.splash_m, 0.0, 1.0e-6, "no flame on the ground, m")];
    }
    if this.ticks < 302 { return; }
    this.done = true;
    // 3 s later 1/e of it is left.
    this.checks.push(near(at("Sea", ["burn_off"]).burn_off, 0.3679, 0.03, "and dies away"));
    this.checks.push(t_true(this.most > 0.6 && this.least < 0.25, "a small torque comes in pulses, from " + this.least + " to " + this.most));
    report_verdict(this.checks, "STAGE FLAME AND LOADS", "STAGE_FLAME_AND_LOADS");
}
