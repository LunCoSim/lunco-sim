// @timing presentation
// The Scout's views while Scout is possessed.
// - The `switch_mode` key steps through the possessed vehicle's views only: its
//   follow camera and the cameras authored under the Scout. The
//   `cycle_world_camera` chord steps through every world camera.
// - Seen through the mast camera while Scout drives and pans, the window
//   presents every simulated tick once, in order: its clock rarely waits for
//   a tick that has not arrived and no tick is skipped. The window can only
//   present ticks that arrive, so this is judged while the simulation keeps
//   real time; a simulation that falls behind fails its own check instead.
// Negative case: a stalled window must drop its backlog, which the same
// counters report.
// Keys come from the controller-owned bindings.
// Run on the open Crater Cup demo with `RunScenarioAsset`.
const TEST_SCENE = "scenes/luncosim/crater_cup.usda";
const AVATAR = "/World/Avatar";
const SCOUT = "/World/Scout";
const MAST_CAMERA = "/World/Scout/Turret/Head/MastCam";
// The Scout's follow camera and its three authored cameras.
const VEHICLE_VIEWS = 4;
const DRIVE_S = 4.0;
// Updates that wait for a late tick, at most this fraction of presented ticks.
const MAX_UNDERRUN_FRACTION = 0.02;
// Lowest measured arrival rate, simulated seconds per real second, at which
// the simulation counts as keeping real time.
const MIN_ARRIVAL_RATE = 0.95;

fn simulation_dependencies(me, ctx) {
    #{modelica_entities: [find_path(SCOUT)], entity_reads: [find_path(SCOUT)],
      entity_writes: [find_path(SCOUT)],
      query_reads: ["GetReadiness", "PresentationWorldStatus"], required_inputs: []}
}

fn require(result) { if !result.ok { throw result.to_string(); } }

fn bound_key(bindings, intent) {
    for entry in bindings.effective_intents {
        if entry.name == intent && entry.keys.len() > 0 { return entry.keys[0]; }
    }
    throw "no key is bound to " + intent;
}

fn bound_chord(bindings, intent) {
    for entry in bindings.effective_intents {
        if entry.name == intent && entry.chords != () && entry.chords.len() > 0 { return entry.chords[0]; }
    }
    throw "no chord is bound to " + intent + ": " + bindings.effective_intents.to_string();
}

fn hold(keys) {
    input_focus(true);
    for key in keys { input_key_press(key); }
}

fn release(keys) { for key in keys { input_key_release(key); } }

fn in_vehicle(camera) { camera == AVATAR || camera.starts_with(SCOUT + "/") }

fn status() { query("PresentationWorldStatus", #{}) }

fn possess(me) {
    this.checks = [];
    this.scout = find_path(SCOUT);
    let bindings = query_answer(this.bindings).data;
    this.vehicle_key = bound_key(bindings, "switch_mode");
    this.world_chord = bound_chord(bindings, "cycle_world_camera");
    this.forward_key = bound_key(bindings, "forward");
    this.pan_key = bound_key(bindings, "auxiliary_4");
    this.seen = [];
    require(cmd("AcquireControl", #{target: this.scout, bind_camera: true}));
}

fn record_view(me) {
    release(this.held);
    this.seen.push(current_camera_name());
}

// One press of the "vehicle" or "world" binding, held until the view changes,
// then released. The keys are resolved when the step runs.
fn step_view(binding) {
    seq([once(|m| {
             this.before = current_camera_name();
             this.held = if binding == "vehicle" { [this.vehicle_key] } else { this.world_chord };
             hold(this.held);
         }),
         wait_until(|m| current_camera_name() != this.before),
         once(Fn("record_view")), wait(0.2)])
}

fn check_vehicle(me) {
    let inside = this.seen.filter(|camera| in_vehicle(camera));
    // From any view, the first press enters the Scout's views; the next
    // VEHICLE_VIEWS presses go round them once and return.
    this.checks.push(t_true(inside.len() == this.seen.len()
        && this.seen.contains(MAST_CAMERA) && this.seen[0] == this.seen[VEHICLE_VIEWS],
        this.vehicle_key + " steps through the Scout's views only and returns: "
            + this.seen_start + " -> " + this.seen));
    this.seen = [];
}

fn check_world(me) {
    let outside = this.seen.filter(|camera| !in_vehicle(camera));
    this.checks.push(t_true(outside.len() > 0,
        this.world_chord + " steps through world cameras beyond the Scout: " + this.seen));
}

fn drive(me) {
    require(cmd("SetUserCamera", #{name: MAST_CAMERA}));
    input_focus(true);
    input_key_press(this.forward_key);
    input_key_press(this.pan_key);
    this.start = status();
    this.mark = clock_snapshot().world_sim_s;
    this.min_rate = ();
}

// Track the lowest arrival rate while driving; true once the drive is done.
fn driving(me) {
    let rate = status().arrival_rate;
    if rate != () && (this.min_rate == () || rate < this.min_rate) { this.min_rate = rate; }
    clock_snapshot().world_sim_s - this.mark > DRIVE_S
}

fn check_cadence(me) {
    let end = status();
    input_key_release(this.forward_key);
    input_key_release(this.pan_key);
    let presented = end.snapshot_tick - this.start.snapshot_tick;
    let underruns = end.underruns - this.start.underruns;
    let dropped = end.dropped_ticks - this.start.dropped_ticks;
    this.checks.push(t_true(current_camera_name() == MAST_CAMERA, "the window shows the mast camera"));
    let kept_real_time = this.min_rate != () && this.min_rate >= MIN_ARRIVAL_RATE;
    this.checks.push(t_true(kept_real_time,
        "the simulation keeps real time while Scout drives: lowest arrival rate " + this.min_rate));
    if kept_real_time {
        this.checks.push(t_true(presented > 0
            && underruns.to_float() <= MAX_UNDERRUN_FRACTION * presented.to_float() && dropped == 0,
            "through the mast camera every tick is presented once: " + presented + " ticks, "
                + underruns + " underruns, " + dropped + " dropped"));
    }
    this.stalled = end;
    require(cmd("StallPresentationWorld", #{seconds: 0.5}));
}

fn finish(me) {
    let end = status();
    this.checks.push(t_true(end.dropped_ticks > this.stalled.dropped_ticks,
        "a stalled window drops its backlog and reports it: "
            + (end.dropped_ticks - this.stalled.dropped_ticks) + " dropped"));
    require(cmd("ReleaseControlSource", #{source: find_path(AVATAR)}));
    report_verdict(this.checks, "CRATER CUP SCOUT VIEW", "CRATER_CUP_SCOUT_VIEW");
}

fn task(me, ctx) {
    seq([wait_until(|m| query("GetReadiness").ready),
         once(|m| { this.bindings = request_query("InspectInputBindings", #{}); }),
         wait_until(|m| query_answer(this.bindings).status != "pending"),
         once(Fn("possess")),
         wait_until(|m| is_controlled(this.scout)), wait(0.3),
         once(|m| { this.seen_start = current_camera_name(); }),
         repeat(VEHICLE_VIEWS + 1, step_view("vehicle")),
         once(Fn("check_vehicle")),
         repeat(VEHICLE_VIEWS + 1, step_view("world")),
         once(Fn("check_world")),
         once(Fn("drive")),
         wait_until(Fn("driving")), once(Fn("check_cadence")),
         wait_until(|m| status().stalls_completed > this.stalled.stalls_completed), wait(0.3),
         once(Fn("finish"))])
}
