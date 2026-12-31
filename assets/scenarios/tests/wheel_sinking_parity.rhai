//! Wheel-sinking parity check — does the rover's ride height stay STABLE as it
//! drives over the streamed terrain?
//!
//! Compare the rover's physical ride-height drift with the analytic terrain
//! source over the drive. Rendered terrain fidelity is checked separately by
//! the consumed-camera gates.
//!
//! ## What this measures
//!
//! `sink = TerrainHeight(x,z) − roverY` at each tick. The rover rides above the
//! ground, so only the drift (max − min over the drive) counts. The ground is
//! level, so a rover that rides on it keeps its height.
//!
//! `wheel_sinking` carries the measured values.

const ROVER = "/CameraFlatTerrain/Rover";
const DRIFT_FAIL = 0.3;        // m
const SETTLE_TICKS = 300;      // the drop to the ground and the suspension
const DRIVE_TICKS = 360;       // ~6 s at 60 Hz — crosses several collider tiles
const THROTTLE = 0.5;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [find_path(ROVER)], entity_reads: [], entity_writes: [],
       query_reads: ["TerrainHeight"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.rover = find_path(ROVER);
    this.tick = 0;
    this.start = ();
    this.min_sink = 9999.0;
    this.max_sink = -9999.0;
    this.first_sink = ();
    this.sampled = 0;
    this.done = false;
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.tick += 1;
    if this.tick < SETTLE_TICKS { return; }

    let pos = world_pos(this.rover);
    if pos == () { return; }
    // world_pos returns [x, y, z] (array — rhai indexes by [i], not .x).
    let px = pos[0];
    let py = pos[1];
    let pz = pos[2];

    if this.start == () { this.start = pos; }

    if cmd_refused(drive(this.rover, THROTTLE, 0.0)) { throw "the rover refuses to drive"; }

    // Sample the analytic terrain height under the rover.
    let terrain = query("TerrainHeight", #{ x: px, z: pz });
    if terrain == () || !terrain.found { return; }
    let sink = terrain.height - py;
    this.sampled += 1;
    if this.first_sink == () { this.first_sink = sink; }
    if sink < this.min_sink { this.min_sink = sink; }
    if sink > this.max_sink { this.max_sink = sink; }

    if this.tick % 90 == 0 {
        emit("sink_track", #{
            tick: this.tick, x: px, sink: sink,
            first: this.first_sink, drift: this.max_sink - this.min_sink,
        });
    }

    // Drove long enough → verdict.
    if this.tick >= SETTLE_TICKS + DRIVE_TICKS {
        let dx = px - this.start[0];
        let dz = pz - this.start[2];
        let travelled = sqrt(dx * dx + dz * dz);
        let drift = this.max_sink - this.min_sink;
        this.done = true;
        emit("wheel_sinking", #{
            first: this.first_sink, min_sink: this.min_sink,
            max_sink: this.max_sink, drift: drift, sampled: this.sampled,
        });
        report_verdict([
            t_true(this.sampled > DRIVE_TICKS / 2, "the ground height is known along the drive: " + this.sampled),
            t_true(travelled > 3.0, "the rover drives over the terrain: " + travelled + " m"),
            t_true(this.first_sink < 0.0, "the rover rides above the ground: " + this.first_sink + " m"),
            t_true(drift <= DRIFT_FAIL, "the rover keeps its height above the ground: " + drift + " m")
        ], "WHEEL SINKING PARITY", "WHEEL_SINKING_PARITY");
    }
}
