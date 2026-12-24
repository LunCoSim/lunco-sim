// Terrain detail prepared ahead of a moving camera, in terrain_look_ahead.usda.
//
// A drone camera flies low over the ground at 40 m/s while the viewport camera
// stands still. At that speed detail comes too late when loading starts once
// the drone is there. The drone is neither the viewport camera nor an avatar,
// so it shows that every camera that draws gets its detail in time. A camera
// at rest and a camera that jumps must get nothing.
const TEST_KIND = "editor";
const ROOT = "/TerrainLookAhead";
const DRONE = ROOT + "/Drone";
const SPEED = 40.0;
const LEAD_S = 2.5;
const HEIGHT = 6.0;
const START_Z = 440.0;
const LENGTH = 800.0;
// The flight reaches a steady speed and the first detail within this time.
const WARM_UP_S = 2.0;
const STILL_READS = 30;
const MIN_READS = 60;
const MAX_READS = 6000;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [find_path(DRONE)], entity_writes: [find_path(DRONE)],
       query_reads: ["TerrainHeight", "TerrainLodStatus"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.phase = "create"; this.done = false; this.reads = 0; this.still = 0;
    this.travelled = 0.0; this.flown = 0; this.full = 0; this.coarsest = 99;
    this.ahead = 0; this.wrong = ""; this.watcher_ahead = 0; this.watcher_changes = 0;
    this.jump_ahead = 0;
}

fn place(z) {
    let ground = query("TerrainHeight", #{x: 0.0, z: z});
    if ground == () || ground.found != true { return false; }
    cmd("MoveEntity", #{entity_id: find_path(DRONE), translation: [0.0, ground.height + HEIGHT, z]}).ok
}

fn finish(checks) {
    this.done = true;
    print("[look-ahead] reads=" + this.flown + " full=" + this.full + " ahead=" + this.ahead
        + " coarsest=" + this.coarsest + " watcher_ahead=" + this.watcher_ahead
        + " watcher_changes=" + this.watcher_changes + " jump_ahead=" + this.jump_ahead + " " + this.wrong);
    report_verdict(checks, "TERRAIN LOOK AHEAD", "TERRAIN_LOOK_AHEAD");
}

// The drone rests with the finest ground under it and nothing left to load.
fn rests(drone, status) {
    let ready = drone.approach_local_m == () && status.stream.pending == 0
        && drone.depth != () && drone.depth == drone.effective_max_depth;
    if ready { this.still += 1; } else { this.still = 0; }
    this.still >= STILL_READS
}

fn on_tick(me, ctx) {
    if this.done { return; }
    // The window draws in real time, so the flight keeps to 1x. The editor
    // runner asks for 64x at some point after the scene starts playing.
    if clock_snapshot().transport_rate != 1.0 { cmd("SetTimeTransport", #{playing: true, rate: 1.0}); return; }
    if this.phase == "create" {
        if !this.place(START_Z) { return; }
        let created = this.window_command("feed", "CreateCameraFeed", #{});
        if created == () { return; }
        if created.ok != true { this.finish([t_true(false, "no camera view: " + created.error)]); return; }
        this.feed = created.data.feed;
        this.phase = "select";
        return;
    }
    if this.phase == "select" {
        let selected = this.window_command("select", "SetCameraFeed",
            #{feed: this.feed, source: find_path(DRONE), label: "Drone", width: 640, height: 360});
        if selected == () { return; }
        if selected.ok != true { this.finish([t_true(false, "the drone camera was refused: " + selected.error)]); return; }
        this.phase = "settle";
        return;
    }
    if this.phase == "fly" {
        this.travelled = (clock_snapshot().physics_elapsed_s - this.departed) * SPEED;
        if this.travelled < LENGTH { this.place(START_Z - this.travelled); }
    }
    let status = this.window_query("terrain", "TerrainLodStatus", #{});
    if status == () { return; }
    this.reads += 1;
    if this.reads > MAX_READS {
        this.finish([t_true(false, "timed out in " + this.phase + " " + status.camera_cover)]);
        return;
    }
    let drone = (); let watcher = ();
    for view in status.camera_cover {
        if view.camera == status.viewport_camera { watcher = view; } else { drone = view; }
    }
    if drone == () || watcher == () { return; }
    if watcher.approach_local_m != () { this.watcher_ahead += 1; }
    if this.phase == "settle" {
        if !this.rests(drone, status) { return; }
        this.watcher = watcher.draw_revision;
        this.departed = clock_snapshot().physics_elapsed_s;
        this.phase = "fly";
        return;
    }
    if this.phase == "fly" {
        if watcher.draw_revision != this.watcher { this.watcher_changes += 1; this.watcher = watcher.draw_revision; }
        if this.travelled >= LENGTH { this.phase = "stop"; this.still = 0; return; }
        if this.travelled < WARM_UP_S * SPEED { return; }
        this.flown += 1;
        let ahead = drone.approach_local_m;
        if ahead != () && abs(ahead[2] + SPEED * LEAD_S) < 0.3 * SPEED * LEAD_S && abs(ahead[0]) < 4.0 { this.ahead += 1; }
        else { this.wrong = "last wrong path " + ahead; }
        if drone.depth == drone.effective_max_depth { this.full += 1; }
        if drone.depth != () && drone.depth < this.coarsest { this.coarsest = drone.depth; }
        return;
    }
    if this.phase == "stop" {
        if !this.rests(drone, status) { return; }
        this.place(START_Z);
        this.phase = "jump"; this.still = 0;
        return;
    }
    // A jump of the whole flight is a cut to another place, not a motion.
    if drone.approach_local_m != () { this.jump_ahead += 1; }
    if !this.rests(drone, status) { return; }
    this.finish([
        t_true(this.flown >= MIN_READS, "too few readings in flight: " + this.flown),
        t_true(this.ahead * 100 >= this.flown * 95,
            "the path ahead of the drone was wrong in " + (this.flown - this.ahead) + " of " + this.flown + " readings"),
        t_true(this.full * 100 >= this.flown * 95,
            "the ground under the drone had full detail in only " + this.full + " of " + this.flown + " readings"),
        t_true(this.watcher_ahead == 0, "a camera at rest prepared a path ahead"),
        t_true(this.watcher_changes == 0, "the drone changed the ground of the still camera"),
        t_true(this.jump_ahead == 0, "a jump was taken for a motion"),
    ]);
}
