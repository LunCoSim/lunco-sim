// Liquid in tanks against what is known: a cloud falls freely, a round tank sloshes with the period of NASA SP-106 and
// its surface tilts to the push, and force and momentum agree. Negative cases: without a push nothing settles and the
// outlet stays bare, a push the wrong way empties the lower end, and settled liquid leaves when the push ends.
// From 2400 s on, liquid flows into `Sideways` and `Standing` and out of `Afloat`: it wells up as a fountain would under a small push, and hardly on the ground.
const ROOT = "/TankLiquidTest/";
const TANKS = ["Settling", "Afloat", "Sideways", "Reversed", "Standing"];
const PACE = 60.0;
const STOP_TICKS = 2400;     // 40 s: 2400 s of the liquid's time
const END_TICKS = 4200;      // 70 s

fn simulation_dependencies(me, ctx) {
    let models = global::TANKS.map(|n| find_path(global::ROOT + n + "/Liquid"));
    #{ modelica_entities: models, entity_reads: models, entity_writes: models, query_reads: [], required_inputs: [] }
}
fn on_start(me, ctx) { this.ticks = 0; this.done = false; this.at_350 = (); this.pushed = (); this.crossings = []; this.last = (); this.covered_s = -1.0; this.tilt = 0.0; this.tilts = 0; }
fn at(tank, port) { get(find_path(global::ROOT + tank + "/Liquid"), port) }

fn on_tick(me, ctx) {
    if this.done { return; }
    let lower = at("Settling", "lower"); let tilt = at("Sideways", "tilt_x");
    if lower == () || tilt == () || at("Standing", "period_s") == () { return; }
    this.ticks += 1; let clock = this.ticks.to_float() / 60.0 * global::PACE;
    if this.at_350 == () && clock >= 350.0 { this.at_350 = lower; }
    if this.covered_s < 0.0 && at("Settling", "covered") > 0.5 { this.covered_s = clock; }
    // Mean tilt and period of the slosh that a sideways push begins.
    if this.last != () && this.last > -0.1 && tilt <= -0.1 { this.crossings.push(clock); }
    this.last = tilt; if clock > 1800.0 && clock < 2400.0 { this.tilt += tilt; this.tilts += 1; }
    if this.ticks == global::STOP_TICKS {
        this.pushed = #{ lower: lower, force: at("Settling", "force_y") };
        write_ports(find_path(global::ROOT + "Settling"  + "/Liquid"), [["accel_y", 0.0]]);
        for flow in [["Sideways", 370.0], ["Standing", 370.0], ["Afloat", -370.0]] { write_ports(find_path(global::ROOT + flow[0] + "/Liquid"), [["flow_kgs", flow[1]]]); }
    }
    if this.ticks < global::END_TICKS { return; }
    this.done = true;
    // 78 t of oxygen lie 1.12 m deep and fall through 16.9 m: 1/cosh(350/184)^2 is still loose after 350 s.
    let gone = sqrt(2.0 * (18.0 - 78000.0 / 1140.0 / 60.8212) / 0.001); let left = 1.0 / cosh(350.0 / gone); let expected = 1.0 - left * left;
    let period = if this.crossings.len() > 1 { this.crossings[1] - this.crossings[0] } else { 0.0 };
    report_verdict([
        t_true(abs(this.at_350 - expected) < 0.02, "a push of 1 mm/s2 settles like a free fall: " + this.at_350 + " of the liquid after 350 s, expected " + expected),
        t_true(this.covered_s > 500.0 && this.covered_s < 1800.0, "the outlet is covered once the waves have died down: " + this.covered_s + " s"),
        t_true(abs(this.pushed.force + 78.0) < 0.5, "settled liquid presses on the tank with its mass times the push, 78 N: " + this.pushed.force),
        t_true(at("Settling", "lower") < 0.95, "when the push ends the liquid leaves the outlet: " + at("Settling", "lower")),
        // 370 kg/s of oxygen under a plate 1.5 m in radius go 0.0459 m/s, which lifts them 1.055 m; 0.22 of the radius is the limit.
        t_true(abs(at("Sideways", "swell_m") - 0.968) < 0.02, "what flows in wells up over the inlet, to its limit of 0.97 m: " + at("Sideways", "swell_m")),
        t_true(at("Standing", "swell_m") < 0.001 && at("Standing", "swell_m") > 0.0, "on the ground the same flow hardly lifts the surface: " + at("Standing", "swell_m")),
        t_true(at("Sideways", "current") > 0.5 && at("Sideways", "current_m") > 10.0, "the inlet sets the liquid in motion: " + at("Sideways", "current")),
        t_true(abs(at("Settling", "current")) < 0.001 && abs(at("Settling", "swell_m")) < 0.001, "without a flow there is no current: " + at("Settling", "current")),
        t_true(at("Afloat", "lower") < 0.05 && at("Afloat", "covered") < 0.5, "without a push nothing settles: " + at("Afloat", "lower")),
        t_true(at("Reversed", "upper") > 0.95 && at("Reversed", "covered") < 0.5, "a push the wrong way carries it to the other end: " + at("Reversed", "upper")),
        t_true(abs(period / 307.0 - 1.0) < 0.05, "it sloshes with the period of a round tank, 307 s: " + period),
        t_true(abs(this.tilt / this.tilts + 0.1) < 0.02, "the surface leans as the pushes add up, 1 in 10: " + this.tilt / this.tilts),
        t_true(abs(at("Standing", "period_s") / 3.10 - 1.0) < 0.05, "on the ground the same tank sloshes in 3.1 s: " + at("Standing", "period_s"))
    ], "TANK LIQUID", "TANK LIQUID");
}
