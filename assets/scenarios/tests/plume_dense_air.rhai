// A nozzle whose exit pressure is below the air pressure gives a jet, narrower than
// the nozzle, instead of an error. As the air thins the jet widens without a break,
// equals the nozzle where the pressures match, and ends as the vacuum jet. Invalid
// gas data is refused in rocket_plume_invalid_gas.
const JET = "/PlumeDenseAir/Jet";
// 100 s of thinning air at 60 ticks a second: from 2 atmospheres to 0.1 Pa.
const SWEEP_TICKS = 6000;
// The nozzle of the example, m.
const EXIT_RADIUS_M = 0.65;

fn simulation_dependencies(me, ctx) {
    let jet = find_path(JET);
    #{ modelica_entities: [jet], entity_reads: [jet], entity_writes: [], query_reads: [], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.ticks = 0;
    this.done = false;
    this.matched = ();
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.ticks += 1;
    let jet = find_path(JET);
    let ratio = get(jet, "pressure_ratio");
    let radius = get(jet, "end_radius_m");
    // The reading nearest to matched pressure.
    if ratio != () && radius != () && ratio > 0.0
        && (this.matched == () || (ratio - 1.0).abs() < (this.matched[0] - 1.0).abs()) {
        this.matched = [ratio, radius];
    }
    if this.ticks < SWEEP_TICKS { return; }
    this.done = true;
    let first = get(jet, "first_radius_m");
    let reach = get(jet, "first_light_reach");
    let vacuum = get(jet, "vacuum_difference");
    let step = get(jet, "largest_step");
    let residual = get(jet, "worst_residual");
    print("[plume-dense-air] first radius=" + first + " m, light reach=" + reach + ", matched=" + this.matched
        + ", vacuum difference=" + vacuum + ", largest step=" + step + ", residual=" + residual);
    let checks = [];
    if first == () || reach == () || vacuum == () || step == () || residual == () || this.matched == () {
        checks.push("the model reports its outputs");
    } else {
        checks.push(t_true(first > 0.5 * EXIT_RADIUS_M && first < EXIT_RADIUS_M,
            "in two atmospheres the jet is narrower than the nozzle, " + first + " m"));
        checks.push(t_true(reach > 0.0 && reach < 0.5,
            "in dense air the light fades along the jet, " + reach));
        checks.push(t_true((this.matched[1] - EXIT_RADIUS_M).abs() < 0.02 * EXIT_RADIUS_M,
            "at matched pressure the jet has the nozzle's radius, " + this.matched[1] + " m"));
        checks.push(t_true(vacuum < 1.0e-3, "it ends as the vacuum jet, " + vacuum));
        checks.push(t_true(step > 0.0 && step < 0.5, "it widens without a break, " + step + " exit radii in 0.1 s"));
        checks.push(t_true(residual < 1.0e-9, "mass, energy and thrust are kept, " + residual));
    }
    report_verdict(checks, "PLUME DENSE AIR", "PLUME_DENSE_AIR");
}
