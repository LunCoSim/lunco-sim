// @timing presentation
// Wheel trails follow solved wheel contact in the window, as one windowed
// editor scene test.
//
// Two rovers, one on raycast and one on physical wheels, drive straight over a
// DEM terrain, and a third drives over a static slab. Every wheel must leave
// one connected stroke as long as the drive, as wide as its tire, painted on
// the terrain or drawn as a ribbon on the slab.
//
// The negative cases: a parked rover leaves no stroke. A rover lifted off the
// ground, and one lying on its back, leave nothing, and landing starts a new
// stroke that is not joined to the last one.
const TEST_KIND = "editor";

const VERDICT = "VEHICLE_TRAIL_CONTACT";

fn rovers() { ["Raycast", "Physical", "OnSlab", "Parked"] }
fn driven() { ["Raycast", "Physical", "OnSlab"] }
fn path(name) { `/VehicleTrail/${name}` }

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["InspectVehicleTrail", "ReadExposures"], required_inputs: [] }
}

fn length_of(stroke) { vlen(vsub(stroke.end, stroke.start)) }

fn last_stroke(lane) { lane.strokes[lane.strokes.len() - 1] }

// What a lane has recorded: it changes with any new or moved point.
fn recorded(trail) {
    let out = [];
    for lane in trail.lanes { out.push([lane.wheel_id, lane.sample_count, lane.strokes]); }
    out
}

fn touching(trail) {
    let count = 0;
    for lane in trail.lanes { if lane.contacting { count += 1; } }
    count
}

// Every rover's trail in the window, or `()` while a read is pending. All
// reads are issued together, after the caller's stimulus.
fn read_trails() {
    if this.reads == () {
        this.reads = #{};
        for name in rovers() {
            this.reads[name] = request_query("InspectVehicleTrail", #{ id: find_path(path(name)) });
        }
    }
    let out = #{};
    for name in rovers() {
        let answer = query_answer(this.reads[name]);
        if answer.status == "pending" { return (); }
        if answer.ok != true { throw `the window did not answer for ${name}: ${answer.error}`; }
        out[name] = answer.data;
    }
    this.reads = ();
    out
}

fn is_drawn(trails) {
    for name in driven() {
        for lane in trails[name].lanes {
            if lane.render_width_m == () { return false; }
            if lane.projection == "terrain" && lane.published_revision == () { return false; }
        }
    }
    true
}

fn drive_checks(trails, starts) {
    let checks = [];
    for name in driven() {
        let trail = trails[name];
        let travelled = vlen(vsub(world_pos(find_path(path(name))), starts[name]));
        checks.push(t_moved(travelled, 3.0, `${name} drives`));
        checks.push(t_true(trail.lanes.len() == 4, `${name}: ${trail.lanes.len()} of 4 wheels have a trail`));
        let surface = if name == "OnSlab" { "contact_mesh" } else { "terrain" };
        for lane in trail.lanes {
            let label = `${name} wheel ${lane.wheel_id}`;
            if lane.strokes.len() == 0 { checks.push(t_true(false, `${label} has no stroke`)); continue; }
            // A rigid wheel may hop, which splits its trail into several strokes.
            let whole = vlen(vsub(last_stroke(lane).end, lane.strokes[0].start));
            let marked = 0.0;
            for stroke in lane.strokes { marked += length_of(stroke); }
            checks.push(t_true(lane.contacting, `${label} touches the ground`));
            checks.push(t_true((whole - travelled).abs() < 0.5,
                `${label}: the trail spans the drive (${whole}, ${travelled})`));
            checks.push(t_true(marked > 0.9 * travelled,
                `${label}: the trail has no long gap (${marked} of ${travelled} in ${lane.strokes.len()} strokes)`));
            checks.push(t_true(lane.projection == surface, `${label} is drawn as ${surface} (${lane.projection})`));
            checks.push(t_true(lane.error == (), `${label} has no error (${lane.error})`));
            checks.push(t_true(lane.render_width_m != () && (lane.render_width_m - lane.width_m).abs() < 1.0e-6,
                `${label} is drawn as wide as its tire (${lane.render_width_m}, ${lane.width_m})`));
            checks.push(t_true(surface != "terrain" || lane.published_revision != (),
                `${label} is published to the terrain`));
        }
    }
    let parked = trails.Parked;
    checks.push(t_true(touching(parked) == 4, "negative case, the parked rover stands on 4 wheels"));
    for lane in parked.lanes {
        let long = length_of(last_stroke(lane));
        checks.push(t_true(long < 0.2, `negative case, the parked rover leaves no stroke (${long})`));
    }
    checks
}

fn on_start(me, ctx) {
    this.checks = [];
    this.reads = ();
    this.phase = "settle";
    this.from = ();
    this.done = false;
}

fn next(phase) {
    this.phase = phase;
    this.from = clock_snapshot().admitted_sim_elapsed_s;
}

fn finish() {
    this.done = true;
    report_verdict(this.checks, "VEHICLE TRAIL CONTACT", VERDICT);
}

fn on_tick(me, ctx) {
    if this.done { return; }
    if this.window_overdue(5400) {
        this.checks.push(t_true(false, `timed out in ${this.phase}`));
        this.finish();
        return;
    }
    let now = clock_snapshot().admitted_sim_elapsed_s;
    if this.from == () { this.from = now; }
    let t = now - this.from;
    let lifted = find_path(path("Raycast"));

    if this.phase == "settle" {
        if t < 4.0 { return; }
        this.starts = #{};
        for name in rovers() { this.starts[name] = world_pos(find_path(path(name))); }
        this.next("drive");
        return;
    }
    if this.phase == "drive" {
        if t < 10.0 {
            for name in driven() { drive(find_path(path(name)), 0.4, 0.0); }
            return;
        }
        for name in driven() { brake(find_path(path(name))); }
        // Let the rovers stop and the window paint the last strokes.
        if t < 16.0 { return; }
        let trails = this.read_trails();
        if trails == () { return; }
        if !is_drawn(trails) && t < 60.0 { return; }
        this.checks += drive_checks(trails, this.starts);
        this.before = trails.Raycast;
        this.ground = world_pos(lifted);
        this.rotation = world_rotation(lifted);
        this.checks.push(t_true(set_world_pos(lifted, vadd(this.ground, [0.0, 40.0, 0.0])).ok, "the rover is lifted"));
        this.next("air");
        return;
    }
    if this.phase == "air" {
        // It falls for about 7 s from 40 m.
        if t < 1.0 { return; }
        let trails = this.read_trails();
        if trails == () { return; }
        this.checks.push(t_true(world_pos(lifted)[1] > this.ground[1] + 2.0, "the rover is still in the air"));
        this.checks.push(t_true(touching(trails.Raycast) == 0, "negative case, no wheel touches in the air"));
        this.checks.push(t_true(recorded(trails.Raycast) == recorded(this.before),
            "negative case, the flight adds nothing to the trail"));
        let q = this.rotation;
        let roof = set_world_pose(lifted, vadd(this.ground, [4.0, 0.5, 0.0]), [-q[1], q[0], q[3], -q[2]]);
        this.checks.push(t_true(roof.ok, "the rover is put on its back"));
        this.next("roof");
        return;
    }
    if this.phase == "roof" {
        if t < 4.0 { return; }
        let trails = this.read_trails();
        if trails == () { return; }
        this.checks.push(t_true(world_up(lifted)[1] < -0.5, "the rover lies on its back"));
        this.checks.push(t_true(recorded(trails.Raycast) == recorded(this.before),
            "negative case, lying on the back adds nothing to the trail"));
        let landing = set_world_pose(lifted, vadd(this.ground, [8.0, 0.5, 0.0]), this.rotation);
        this.checks.push(t_true(landing.ok, "the rover is put back on its wheels"));
        this.next("landing");
        return;
    }
    if t < 6.0 {
        drive(lifted, 0.4, 0.0);
        return;
    }
    let trails = this.read_trails();
    if trails == () { return; }
    brake(lifted);
    let lanes = trails.Raycast.lanes;
    this.checks.push(t_true(lanes.len() == 4, `${lanes.len()} of 4 wheels have a trail after landing`));
    for lane in lanes {
        for old in this.before.lanes {
            if old.wheel_id != lane.wheel_id { continue; }
            let stroke = last_stroke(lane);
            let previous = last_stroke(old);
            this.checks.push(t_true(stroke.id != previous.id && length_of(stroke) > 0.5,
                `wheel ${lane.wheel_id} starts a new stroke after landing (${stroke.id}, ${previous.id})`));
            this.checks.push(t_true(vlen(vsub(stroke.start, previous.end)) > 2.0,
                `wheel ${lane.wheel_id}: the new stroke starts where the rover landed`));
        }
    }
    this.finish();
}
