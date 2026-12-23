// @timing presentation
// A small satellite on an authored Earth orbit stays steady and visible to a
// camera following it.
//
// Motion: the celestial tree is re-solved only when its angular error budget
// opens, about every 0.16 s for a LEO body; the satellite itself is placed
// every frame. The test sets the production celestial tolerance (the scene
// runner otherwise solves every frame). Over 60 simulation ticks at 1x the satellite
// moves on every frame in which time advances and no step is far beyond the distance its
// orbital speed covers in one frame. Stepping it only when the error budget
// opened moved it about 1.3 km on one frame in six.
//
// View: the Avatar follows the 0.3 m satellite, a sphere so that its sunlit
// half faces the camera wherever the Sun is. The window is measured with
// the satellite shown and then hidden; the shown frame must have clearly more
// lit pixels. A near plane sized for the planet below (550 m at this
// altitude) clipped the satellite and left the two frames identical.
const TEST_KIND = "editor";
// Each phase is bounded in window frames, one per answered window read:
// simulated time runs far ahead of the window that captures.
const MAX_PHASE_FRAMES = 600;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [], query_reads: ["ReadExposures"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.phase = "settle";
    this.waited = 0;
    this.frames = 0;
    this.frames_phase = "settle";
    this.answers = #{};
    this.checks = [];
    this.samples = [];
    this.ticks = 0;
    this.follow_s = 0.0;
    this.camera_m = -1.0;
    this.sat = -1;
    this.measures = #{};
    this.failed = #{};
}

fn on_event(me, evt, ctx) {
    if evt.name == "viewport.image.measured" { this.measures[evt.value.request] = evt.value; }
    if evt.name == "viewport.image.failed" { this.failed[evt.value.request] = evt.value.error; }
}

// The window's answer to the one `name` command issued under `key`, or ()
// while it is pending.
fn answer(key, name, params) {
    if !(key in this.answers) {
        let r = this.window_command(key, name, params);
        if r == () { return (); }
        this.answers[key] = r;
    }
    this.answers[key]
}

// Seconds of the tick the scene's positions belong to. The satellite is placed
// at each tick; the snapshot's celestial epoch is the per-frame sample taken
// before the frame's ticks ran.
fn tick_seconds() { clock_snapshot().admitted_sim_elapsed_s }

fn measure(token) {
    let r = this.answer("measure_" + token, "MeasureScreenshot", #{ threshold: 0.05, request: token });
    if r == () { return false; }
    if !r.ok { this.finish("MeasureScreenshot " + token + " refused: " + r.error); }
    r.ok
}

fn set_body_visible(visible) {
    let body = find("/OrbitFollow/Sat/Body");
    let r = cmd("SetSceneView", #{ batches: [#{ target: body,
        writes: [#{ property: "visibility", value: #{ Bool: #{ value: visible } } }] }] });
    if !r.ok { this.finish("SetSceneView refused: " + r.error); }
    r.ok
}

fn finish(problem) {
    if problem != "" { this.checks.push(t_true(false, problem)); }
    this.phase = "done";
    report_verdict(this.checks, "ORBIT FOLLOW", "ORBIT_FOLLOW");
}

fn distance(a, b) {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    // The camera arm settles and the window draws in real time, so this test
    // runs at 1x. The editor runner asks for 64x at some point after the scene
    // starts playing.
    if clock_snapshot().transport_rate != 1.0 { cmd("SetTimeTransport", #{ playing: true, rate: 1.0 }); return; }
    this.waited += 1;
    if this.frames_phase != this.phase { this.frames_phase = this.phase; this.frames = 0; }
    let frame = this.window_query("frame", "ReadExposures", #{ surface: "engine-health" });
    if frame != () {
        if frame.ok == false { this.finish("ReadExposures failed: " + frame.to_string()); return; }
        this.frames += 1;
    }
    if this.frames > MAX_PHASE_FRAMES { this.finish("timed out in phase " + this.phase); return; }
    if this.phase == "settle" {
        if this.waited == 1 {
            // The scene runner solves the celestial tree every frame; use the
            // production error budget, under which the gate opens about every
            // 0.16 s for this orbit.
            let set = cmd("SetCelestialCadence", #{ tolerance_deg: 0.01 });
            let refused = cmd("SetCelestialCadence", #{ tolerance_deg: 0.0 });
            this.checks.push(t_true(set.ok, "the production celestial tolerance is in force: " + set));
            this.checks.push(t_true(!refused.ok && refused.error.contains("greater than zero"),
                "a zero tolerance is refused: " + refused));
        }
        if this.sat < 0 { this.sat = find("/OrbitFollow/Sat"); }
        if this.sat < 0 || world_pos(this.sat) == () { return; }
        // Let scene time selection and the first solve settle.
        if this.waited < 30 { return; }
        this.phase = "sample";
        return;
    }
    if this.phase == "sample" {
        this.samples.push(#{ p: world_pos(this.sat), t: tick_seconds() });
        let n = this.samples.len();
        if n >= 2 && this.samples[n - 1].t > this.samples[n - 2].t { this.ticks += 1; }
        // Sample 60 simulation ticks, however fast the window renders.
        if this.ticks < 60 && n < 2000 { return; }
        // Time advances on the simulation tick; a window rendering
        // faster shows some frames at the same instant.
        let advanced = 0;
        let moved = 0;
        let largest = 0.0;
        let largest_expected = 0.0;
        for i in 1..this.samples.len() {
            let a = this.samples[i - 1];
            let b = this.samples[i];
            let step = distance(a.p, b.p);
            // ~7.6 km/s in LEO; allow 50% for the frame-to-frame spread.
            let expected = 7600.0 * (b.t - a.t) * 1.5 + 1.0;
            if b.t > a.t {
                advanced += 1;
                if step > 0.0 { moved += 1; }
            }
            if step - expected > largest - largest_expected { largest = step; largest_expected = expected; }
        }
        this.checks.push(t_true(advanced >= 50 && moved >= advanced - 2,
            "the satellite moves whenever time advances: " + moved + " of " + advanced + " frames"));
        this.checks.push(t_true(largest <= largest_expected,
            "no frame jumps beyond its orbital motion: worst step " + largest + " m against " + largest_expected + " m"));
        this.phase = "follow";
        return;
    }
    if this.phase == "follow" {
        let follow = this.answer("follow", "FollowTarget", #{ target: this.sat });
        if follow == () { return; }
        // The scene's avatar arrives after its root is placed in the world;
        // until then the follow is refused, so ask again.
        if !follow.ok && follow.error.contains("embodiment") { this.answers.remove("follow"); return; }
        this.checks.push(t_true(follow.ok, "the Avatar follows the satellite: " + follow));
        this.phase = "frame";
        this.follow_s = tick_seconds();
        return;
    }
    if this.phase == "frame" {
        // Let the arm settle for 3 s, however fast the window renders.
        if tick_seconds() - this.follow_s < 3.0 { return; }
        // The four requests are issued together, in this order.
        let zero = this.answer("zero", "MeasureScreenshot", #{ threshold: 0.0, request: "zero" });
        let empty = this.answer("empty", "MeasureScreenshot", #{ threshold: 0.5, region: [0, 0, 0, 4], request: "empty" });
        let outside = this.answer("outside", "MeasureScreenshot", #{ threshold: 0.5, region: [100000, 100000, 4, 4], request: "outside" });
        let busy = this.answer("busy", "MeasureScreenshot", #{ threshold: 0.5, request: "busy" });
        if zero == () || empty == () || outside == () || busy == () { return; }
        this.checks.push(t_true(!zero.ok && zero.error.contains("between 0 and 1"), "a zero luma threshold is refused: " + zero));
        this.checks.push(t_true(!empty.ok && empty.error.contains("positive"), "an empty region is refused: " + empty));
        this.checks.push(t_true(outside.ok, "a region is admitted before the frame size is known: " + outside));
        this.checks.push(t_true(!busy.ok && busy.error.contains("pending"),
            "a second capture while one is pending is refused: " + busy));
        this.phase = "outside";
        return;
    }
    if this.phase == "outside" {
        if !this.failed.contains("outside") { return; }
        this.checks.push(t_true(this.failed.outside.contains("outside the"),
            "a region outside the frame fails the measurement: " + this.failed.outside));
        let avatar = find("Avatar");
        this.camera_m = if avatar < 0 { -1.0 } else { distance(world_pos(avatar), world_pos(this.sat)) };
        if !this.measure("shown") { return; }
        this.phase = "shown";
        return;
    }
    if this.phase == "shown" {
        if !this.measures.contains("shown") { return; }
        if !this.set_body_visible(false) { return; }
        this.phase = "hide";
        return;
    }
    if this.phase == "hide" {
        if this.frames < 10 { return; }
        if !this.measure("hidden") { return; }
        this.phase = "hidden";
        return;
    }
    if this.phase == "hidden" {
        if !this.measures.contains("hidden") { return; }
        let shown = this.measures.shown;
        let hidden = this.measures.hidden;
        let pixels = shown.width * shown.height;
        let gained = shown.lit_count - hidden.lit_count;
        this.checks.push(t_true(gained > pixels / 200,
            "the followed satellite is visible: " + gained + " more lit pixels of " + pixels
            + " (shown " + shown.lit_count + ", hidden " + hidden.lit_count + ", camera "
            + this.camera_m + " m from it)"));
        this.set_body_visible(true);
        this.finish("");
    }
}
