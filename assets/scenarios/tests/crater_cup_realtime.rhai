// Crater Cup keeps real time on the split simulation and window, as one
// windowed editor scene test. Wall time is read from the clock snapshot, so
// the rates below are what a visitor experiences.
//
// Physics rate: at 1x the simulation advances at least RATE_FLOOR of wall
// time and steps at least RATE_FLOOR of the scene's step rate, and every
// fixed tick advances simulated time by exactly one step. Negative case: an
// unreachable transport rate is reported as a shortfall by the same check,
// and still no tick is skipped.
//
// Rover camera: the Scout's mast camera turns at the same rate per simulated
// second at the scene's step rate and at a throttled step rate, and at the
// throttled rate still turns at that full rate per wall second. Negative
// case: a simulation clock at half real time turns it measurably slower per
// wall second, which proves the measurement sees a slowed simulation.
const TEST_KIND = "editor";

const VERDICT = "CRATER_CUP_REALTIME";
const SCOUT = "/World/Scout";
const MAST_CAMERA = "/World/Scout/Turret/Head/MastCam";
const RATE_FLOOR = 0.9;
const OVERLOAD_RATE = 50.0;
const THROTTLED_HZ = 20.0;
const SLOW_CLOCK = 0.5;
// Commands 0.26 rad/s of mast yaw; each turn stays clear of its 1.13 rad limit.
const AZIMUTH = 0.3;
const SETTLE_S = 10.0;
const RATE_WINDOW_S = 6.0;
const RAMP_S = 1.5;
const TURN_WINDOW_S = 1.0;
const TIMEOUT_S = 240.0;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [find_path(SCOUT)], entity_reads: [find_path(SCOUT), find_path(MAST_CAMERA)],
       entity_writes: [find_path(SCOUT)], query_reads: ["GetReadiness"], required_inputs: [] }
}

fn sample() {
    let clock = clock_snapshot();
    #{ wall: clock.wall_elapsed_s, sim: clock.world_sim_s, tick: clock.sim_tick.to_int() }
}

// Horizontal angle of the mast camera's view from the chassis heading.
fn mast_yaw() {
    let camera = world_forward(find_path(MAST_CAMERA));
    let chassis = world_forward(find_path(SCOUT));
    let up = world_up(find_path(SCOUT));
    let cross = [chassis[1] * camera[2] - chassis[2] * camera[1],
                 chassis[2] * camera[0] - chassis[0] * camera[2],
                 chassis[0] * camera[1] - chassis[1] * camera[0]];
    let sine = cross[0] * up[0] + cross[1] * up[1] + cross[2] * up[2];
    let cosine = chassis[0] * camera[0] + chassis[1] * camera[1] + chassis[2] * camera[2];
    sine.atan(cosine)
}

// Simulated seconds per wall second, fixed steps per wall second, and the
// largest gap between counted ticks and simulated time, in steps.
fn rates(from, to, step) {
    let wall = to.wall - from.wall;
    let simulated = to.sim - from.sim;
    let ticks = (to.tick - from.tick).to_float();
    #{ clock: simulated / wall, hz: ticks / wall,
       skipped: (simulated / step - ticks).abs() }
}

fn on_start(me, ctx) {
    this.checks = [];
    this.phase = "settle";
    this.step = dt();
    this.started = ();
    this.mark = ();
    this.azimuth = 0.0;
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    let now = sample();
    if this.started == () { this.started = now; }
    cmd("SetPorts", #{ target: find_path(SCOUT), writes: [["azimuth", this.azimuth]] });
    if now.wall - this.started.wall > TIMEOUT_S {
        this.checks.push(t_true(false, `the ${this.phase} phase did not finish in ${TIMEOUT_S} s`));
        this.phase = "done";
        set_rate(1.0);
        report_verdict(this.checks, "CRATER CUP REALTIME", VERDICT);
        return;
    }
    if this.phase == "settle" {
        // Every measurement is made at a rate this test selects. A runner may
        // select a faster one after the scene loads, and simulated time owed
        // at that rate is run in full, so hold 1x from the start.
        set_rate(1.0);
        if !query("GetReadiness").ready || clock_snapshot().barrier_held { return; }
        if this.mark == () { this.mark = now; return; }
        if now.wall - this.mark.wall < SETTLE_S { return; }
        this.phase = "rate";
        this.mark = now;
        return;
    }
    if this.phase == "rate" {
        if now.wall - this.mark.wall < RATE_WINDOW_S { return; }
        let r = rates(this.mark, now, this.step);
        print(`[realtime] 1x: ${r}`);
        let scene_hz = 1.0 / this.step;
        this.checks.push(t_true(r.clock >= RATE_FLOOR,
            `physics keeps real time at 1x (${r.clock} simulated s per wall s)`));
        this.checks.push(t_true(r.hz >= RATE_FLOOR * scene_hz,
            `physics steps at the scene's ${scene_hz} Hz (${r.hz} Hz achieved)`));
        this.checks.push(t_true(r.skipped <= 1.0,
            `every tick advances one step at 1x (${r.skipped} steps unaccounted)`));
        this.azimuth = AZIMUTH;
        this.phase = "turn";
        this.mark = ();
        this.turn_from = now;
        return;
    }
    if this.phase == "overload" {
        // Measure after the transport change has taken effect.
        if this.mark == () {
            if now.wall - this.overload_from.wall < 0.5 { return; }
            this.mark = now;
            return;
        }
        if now.wall - this.mark.wall < 2.0 { return; }
        let r = rates(this.mark, now, this.step);
        print(`[realtime] ${OVERLOAD_RATE}x: ${r}`);
        this.checks.push(t_true(r.clock < RATE_FLOOR * OVERLOAD_RATE,
            `negative case: ${OVERLOAD_RATE}x is reported as a shortfall (${r.clock}x achieved)`));
        this.checks.push(t_true(r.skipped <= 1.0,
            `an overloaded simulation skips no tick (${r.skipped} steps unaccounted)`));
        this.checks.push(t_true(set_rate(1.0).ok, "the transport returns to 1x"));
        this.phase = "done";
        report_verdict(this.checks, "CRATER CUP REALTIME", VERDICT);
        return;
    }
    if this.phase == "turn" || this.phase == "turn_throttled" || this.phase == "turn_slow" {
        if this.mark == () {
            // Simulated time still owed at the previous rate is run in full,
            // so the window opens once the clock runs at the selected one.
            let opened = this.turn_from;
            if now.wall - opened.wall < RAMP_S { return; }
            let target = if this.phase == "turn_slow" { SLOW_CLOCK } else { 1.0 };
            let clock = (now.sim - opened.sim) / (now.wall - opened.wall);
            if clock > target * 1.1 { this.turn_from = now; return; }
            this.mark = now;
            this.yaw_from = mast_yaw();
            return;
        }
        if now.wall - this.mark.wall < TURN_WINDOW_S { return; }
        let turned = (mast_yaw() - this.yaw_from).abs();
        let wall = now.wall - this.mark.wall;
        let simulated = now.sim - this.mark.sim;
        let turn = #{ per_wall: turned / wall, per_sim: turned / simulated, clock: simulated / wall };
        print(`[realtime] ${this.phase}: ${turn}`);
        if this.phase == "turn" {
            this.turn = turn;
            this.checks.push(t_true(turn.per_sim > 0.1,
                `the mast camera turns (${turn.per_sim} rad per simulated s)`));
            let throttled = cmd("SetSimulationRate", #{ hz: THROTTLED_HZ });
            this.checks.push(t_true(throttled.ok, `the step rate drops to ${THROTTLED_HZ} Hz`));
            this.azimuth = -AZIMUTH;
            this.phase = "turn_throttled";
            this.mark = ();
        } else if this.phase == "turn_throttled" {
            let base = this.turn;
            this.checks.push(t_true((turn.per_sim - base.per_sim).abs() <= 0.15 * base.per_sim,
                `a ${THROTTLED_HZ} Hz step turns the camera at the same simulated rate (${turn.per_sim} vs ${base.per_sim} rad per simulated s)`));
            this.checks.push(t_true(turn.per_wall >= RATE_FLOOR * base.per_sim,
                `a ${THROTTLED_HZ} Hz step turns the camera at full speed in real time (${turn.per_wall} rad per wall s for ${base.per_sim} per simulated s)`));
            this.checks.push(t_true(cmd("SetSimulationRate", #{ hz: 1.0 / this.step }).ok,
                "the step rate returns to the scene's"));
            this.checks.push(t_true(set_rate(SLOW_CLOCK).ok, `the transport runs at ${SLOW_CLOCK}x`));
            this.azimuth = AZIMUTH;
            this.phase = "turn_slow";
            this.mark = ();
        } else {
            let base = this.turn;
            this.checks.push(t_true(turn.per_wall <= 0.7 * base.per_sim,
                `negative case: a ${SLOW_CLOCK}x clock turns the camera slower in real time (${turn.per_wall} rad per wall s for ${base.per_sim} per simulated s)`));
            this.azimuth = 0.0;
            let set = set_rate(OVERLOAD_RATE);
            this.checks.push(t_true(set.ok, `the transport accepts ${OVERLOAD_RATE}x`));
            this.phase = "overload";
            this.mark = ();
            this.overload_from = now;
        }
        this.turn_from = now;
        return;
    }
}
