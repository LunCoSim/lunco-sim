// Which simulation time does the physics state a scenario reads belong to?
//
// A fixed tick runs the scenario first and then steps physics. On tick k the
// scenario clock (`sim_tick()`, `clock_snapshot().fixed_elapsed_s`) already
// reads the end of the step being computed, k·dt, while the physics state it
// reads is from the start of that step, (k−1)·dt, which is
// `clock_snapshot().physics_elapsed_s`. A port write on tick k is admitted at
// the next fixed tick: it acts over step k+1 and is first seen on tick k+2.
// Label physics samples with `physics_elapsed_s`.
//
// A ball falls from rest with nothing to hit, so its speed is g·t exactly.
const TEST_KIND = "headless";
const BALL = "/ClockAlignment/Ball";
const G = 9.81;
const SAMPLES = 60;
const HOLD_TICK = 30;

fn simulation_dependencies(me, ctx) {
    let ball = find_path(BALL);
    #{modelica_entities: [], entity_reads: [ball], entity_writes: [ball],
      query_reads: [], required_inputs: []}
}

fn on_start(me, ctx) {
    this.ball = find_path(BALL);
    this.mass = get(this.ball, "mass");
    this.samples = 0;
    this.done = false;
    this.checks = [];
    this.offset_ok = 0;
    this.state_time_ok = 0;
    this.clock_time_off = 0;
}

fn write_force(force) {
    let r = cmd("SetPorts", #{target: this.ball, writes: [["force_y", force]]});
    this.checks.push(t_true(r.ok, `SetPorts force_y=${force} accepted: ${r}`));
}

// Clock values are single precision; 1e-4 m/s is far below one step of
// gravity (0.16 m/s at 60 Hz).
fn close(a, b) { abs(a - b) <= 1.0e-4 }

fn on_tick(me, ctx) {
    if this.done { return; }
    let c = clock_snapshot();
    let step = c.simulation_dt_s;
    let v = get(this.ball, "velocity_y");
    this.samples += 1;

    if close(c.fixed_elapsed_s - c.physics_elapsed_s, step) { this.offset_ok += 1; }
    // Before the hold the ball has fallen freely for the whole physics time.
    if this.samples <= HOLD_TICK {
        if close(v, -G * c.physics_elapsed_s) { this.state_time_ok += 1; }
        // Labelled with the scenario clock instead, the same state is off by
        // exactly one step of gravity.
        if close(v + G * c.fixed_elapsed_s, G * step) { this.clock_time_off += 1; }
    }

    // A port write on tick k is admitted at the next fixed tick, so it acts
    // over step k+1 and is first seen in the state read on tick k+2. A
    // SetPorts value is latched until it is written again.
    if this.samples == HOLD_TICK {
        this.write_force(this.mass * G);
        this.v_hold = v;
    } else if this.samples == HOLD_TICK + 1 {
        this.checks.push(t_true(close(v, this.v_hold - G * step),
            `the state read on the tick after a write is not yet affected: dv ${v - this.v_hold}`));
        this.v_next = v;
    } else if this.samples == HOLD_TICK + 2 {
        this.checks.push(t_true(close(v, this.v_next),
            `the written force cancels gravity over the following step: dv ${v - this.v_next}`));
        this.write_force(0.0);
        this.v_release = v;
    } else if this.samples == HOLD_TICK + 3 {
        this.checks.push(t_true(close(v, this.v_release),
            `the force stays latched until its release is admitted: dv ${v - this.v_release}`));
        this.v_after = v;
    } else if this.samples == HOLD_TICK + 4 {
        this.checks.push(t_true(close(v, this.v_after - G * step),
            `after the release the ball falls freely again: dv ${v - this.v_after}`));
    }

    if this.samples >= SAMPLES {
        this.done = true;
        let free = HOLD_TICK;
        this.checks.push(t_true(this.offset_ok == SAMPLES,
            `the scenario clock leads the physics state by exactly one step on every tick (${this.offset_ok}/${SAMPLES})`));
        this.checks.push(t_true(this.state_time_ok == free,
            `free-fall speed is g times the physics-state time (${this.state_time_ok}/${free})`));
        this.checks.push(t_true(this.clock_time_off == free,
            `labelled with the scenario clock, free-fall speed is one step of gravity short (${this.clock_time_off}/${free})`));
        report_verdict(this.checks, "PHYSICS CLOCK ALIGNMENT", "PHYSICS_CLOCK_ALIGNMENT");
    }
}
