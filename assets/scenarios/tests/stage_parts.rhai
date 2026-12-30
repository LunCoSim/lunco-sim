// The engine cluster and the control surfaces against numbers worked out by hand, and
// the script helpers that show such numbers. The models come from
// LunCo.Propulsion.Examples.ClusterBurn and LunCo.Aerodynamics.Examples.SteeringCases.
const CLUSTER = "/StageParts/Cluster";
const STEERING = "/StageParts/Steering";
const PORTS = ["thrust", "out_thrust", "out_gimbal_deg", "out_torque_x", "out_torque_y", "out_torque_z",
    "dry_thrust", "dry_propellant", "burnt", "burnt_by_impulse", "mass_gap"];

fn simulation_dependencies(me, ctx) {
    let models = [find_path(CLUSTER), find_path(STEERING)];
    #{ modelica_entities: models, entity_reads: models, entity_writes: [], query_reads: ["ReadPorts"], required_inputs: [] }
}
fn on_start(me, ctx) { this.ticks = 0; this.checks = []; this.done = false; }

fn near(value, expected, tolerance, what) {
    if value == () { return t_true(false, what + " is not reported"); }
    t_true(abs(value - expected) <= tolerance, what + ": " + value + ", expected " + expected)
}
fn same(text, expected) { t_true(text == expected, "text " + text + ", expected " + expected) }

fn helpers() {
    let id = find_path(CLUSTER);
    let one = port_map(id, ["thrust"]);
    [
        t_true(one.contains("thrust") && one.len() == 1, "port_map gives the one port asked for"),
        t_true(port_map(find_path("/StageParts/Nothing"), ["thrust"]).is_empty(), "port_map of a missing prim is empty"),
        t_true(!port_map(id, ["no_such_port"]).contains("no_such_port"), "port_map does not invent a port"),
        same(fixed_text(1.5, 2), "1.50"), same(fixed_text(-0.04, 1), "0.0"), same(fixed_text(-0.05, 2), "-0.05"),
        same(fixed_text(2.996, 2), "3.00"), same(fixed_text(1234.5, 0), "1235"), same(fixed_text(7, 1), "7.0"), same(fixed_text((), 1), "-"),
        same(mission_clock(0.0), "T+00:00:00"), same(mission_clock(59.9), "T+00:00:59"), same(mission_clock(3661.0), "T+01:01:01"),
        same(mission_clock(-10.0), "T-00:00:10"), same(mission_clock(()), "-")
    ]
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.ticks += 1;
    if this.ticks == 60 { this.checks += helpers(); }
    if this.ticks != 1140 && this.ticks != 2100 && this.ticks != 2940 { return; }
    let c = port_map(find_path(CLUSTER), PORTS);
    print("[stage-parts] tick " + this.ticks + ": " + c);
    if this.ticks == 1140 {
        // 19 s, full throttle.
        this.checks.push(near(c.thrust, 1200.0, 0.01, "three engines at full throttle, N"));
        this.checks.push(near(c.out_thrust, 800.0, 0.01, "with one that does not light, N"));
        // Asked for 0.4 and 0.3 rad, 0.5 together: cut to 0.2618, so 0.20944 and 0.15708.
        this.checks.push(near(c.out_gimbal_deg, 15.0, 0.01, "gimbal at its limit, deg"));
        this.checks.push(near(c.out_torque_z, 0.8 * 800.0 * sin(0.20944), 0.01, "torque of the tilt toward +X, N.m"));
        this.checks.push(near(c.out_torque_x, -0.8 * 800.0 * sin(0.15708), 0.01, "torque of the tilt toward +Z, N.m"));
        this.checks.push(near(c.out_torque_y, 0.0523 * 800.0 * 0.4, 0.01, "roll torque at its limit, N.m"));
        this.checks.push(t_true(c.dry_thrust < 12.0 && c.dry_propellant >= 0.0 && c.dry_propellant < 0.01, "the small tank is empty and the thrust gone"));
    } else if this.ticks == 2100 {
        // 35 s: asked for nothing, the engines stay at their lowest throttle.
        this.checks.push(near(c.thrust, 240.0, 0.01, "three engines at the throttle floor, N"));
        this.checks.push(near(get(find_path(STEERING), "worst"), 0.0, 1.0e-6, "fins, flaps and turning damping against hand-worked numbers"));
        this.checks.push(near(get(find_path(STEERING), "no_air"), 0.0, 0.0, "surfaces without air, N.m"));
    } else {
        this.done = true;
        this.checks.push(near(c.thrust, 0.0, 0.01, "engines off, N"));
        this.checks.push(near(c.burnt, c.burnt_by_impulse, 1.0e-6, "propellant burnt for the impulse given, kg"));
        this.checks.push(near(c.mass_gap, 0.0, 1.0e-9, "mass lost or made, kg"));
        report_verdict(this.checks, "STAGE PARTS", "STAGE_PARTS");
    }
}
