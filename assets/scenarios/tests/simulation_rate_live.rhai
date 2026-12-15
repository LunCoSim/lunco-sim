// Production gate: a live simulation-rate change keeps simulated time and
// motion continuous, and an invalid rate is rejected without changing the
// clock. The 50 kg box in simulation_rate_live.usda is lifted at a constant net
// acceleration while the rate drops from the default 60 Hz to 30 Hz.
const TEST_KIND = "headless";
const BODY = "/SandboxScene/Box50";
const G = 1.62;
const LIFT = 2.0;
const RATE = 30.0;

fn simulation_dependencies(me, ctx) {
    let body = find_path(BODY);
    #{modelica_entities: [], entity_reads: [body], entity_writes: [body],
      query_reads: [], required_inputs: []}
}

fn near(value, expected, tolerance) { abs(value - expected) <= tolerance }

fn on_start(me, ctx) {
    this.body = find_path(BODY);
    this.mass = get(this.body, "mass");
    this.start = elapsed_seconds();
    this.previous = this.start;
    this.changed = false;
    this.done = false;
    this.slow_steps = 0;
    this.fast_steps = 0;
    this.checks = [];
    this.checks.push(t_true(near(dt(), 1.0 / 60.0, 1.0e-12),
        "a scene starts at the default 60 Hz simulation rate"));
}

fn on_tick(me, ctx) {
    if this.done { return; }
    let now = elapsed_seconds();
    let step = now - this.previous;
    this.previous = now;
    let t = now - this.start;
    let b = this.body;
    cmd("SetPorts", #{target: b, writes: [
        ["force_y", if t >= 0.3 { this.mass * (G + LIFT) } else { 0.0 }]]});

    if !this.changed {
        if step > 0.0 {
            this.fast_steps += 1;
            if !near(step, 1.0 / 60.0, 1.0e-9) {
                this.checks.push(t_true(false, "a 60 Hz tick advanced " + step + " s"));
            }
        }
        if t >= 1.0 {
            this.changed = true;
            this.change_time = now;
            // on_tick sees the boundary that ends the interval in progress, while
            // the body state is still at the start of that interval.
            this.change_state_time = now - step;
            this.change_velocity = get(b, "velocity_y");
            let invalid_low = cmd("SetSimulationRate", #{hz: 0.0});
            let invalid_high = cmd("SetSimulationRate", #{hz: 20000.0});
            this.checks.push(t_true(invalid_low.ok == false && invalid_high.ok == false,
                "a rate outside the admitted range is rejected"));
            this.checks.push(t_true(near(dt(), 1.0 / 60.0, 1.0e-12),
                "a rejected rate leaves the simulation step unchanged"));
            let accepted = cmd("SetSimulationRate", #{hz: RATE});
            this.checks.push(t_true(accepted.ok != false,
                "a rate inside the admitted range is accepted: " + accepted.to_string()));
            this.checks.push(t_true(near(dt(), 1.0 / RATE, 1.0e-12),
                "the accepted rate is the step of the following ticks"));
        }
        return;
    }

    // The interval in progress when the command ran kept its 60 Hz step; every
    // later interval advances one 30 Hz tick.
    if step > 0.0 {
        this.slow_steps += 1;
        if !near(step, 1.0 / RATE, 1.0e-9) {
            this.checks.push(t_true(false, "a 30 Hz tick advanced " + step + " s"));
        }
    }
    if get(b, "acceleration_valid") > 0.5 && now - this.change_time > 0.2
        && !near(get(b, "acceleration_magnitude"), LIFT, 0.05) {
        this.checks.push(t_true(false, "net acceleration at 30 Hz is "
            + get(b, "acceleration_magnitude") + " m/s^2, expected " + LIFT));
    }
    if now - this.change_time >= 1.0 {
        this.done = true;
        let velocity = get(b, "velocity_y");
        let expected = this.change_velocity + LIFT * ((now - step) - this.change_state_time);
        this.checks.push(t_true(near(velocity, expected, 0.02),
            "velocity stays continuous across the rate change: " + velocity
            + " m/s, expected " + expected));
        this.checks.push(t_true(this.fast_steps >= 50 && this.slow_steps >= 29,
            "both rates supplied completed ticks: " + this.fast_steps + " at 60 Hz, "
            + this.slow_steps + " at 30 Hz"));
        report_verdict(this.checks, "SIMULATION RATE", "SIMULATION_RATE");
    }
}
