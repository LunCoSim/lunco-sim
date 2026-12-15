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
const TIMEOUT_TICKS = 2400;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [], query_reads: [], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.phase = "settle";
    this.waited = 0;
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

fn measure(token) {
    let r = cmd("MeasureScreenshot", #{ threshold: 0.05, request: token });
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
    this.waited += 1;
    if this.waited > TIMEOUT_TICKS { this.finish("timed out in phase " + this.phase); return; }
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
        this.samples.push(#{ p: world_pos(this.sat), t: clock_snapshot().celestial_epoch_jd * 86400.0 });
        let n = this.samples.len();
        if n >= 2 && this.samples[n - 1].t > this.samples[n - 2].t { this.ticks += 1; }
        // Sample 60 simulation ticks, however fast the window renders.
        if this.ticks < 60 && n < 2000 { return; }
        // Celestial time advances on the simulation tick; a window rendering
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
        let follow = cmd("FollowTarget", #{ target: this.sat });
        this.checks.push(t_true(follow.ok, "the Avatar follows the satellite: " + follow));
        this.phase = "frame";
        this.waited = 0;
        this.follow_s = clock_snapshot().celestial_epoch_jd * 86400.0;
        return;
    }
    if this.phase == "frame" {
        // Let the arm settle for 3 s, however fast the window renders.
        if clock_snapshot().celestial_epoch_jd * 86400.0 - this.follow_s < 3.0 { return; }
        let zero = cmd("MeasureScreenshot", #{ threshold: 0.0, request: "zero" });
        let empty = cmd("MeasureScreenshot", #{ threshold: 0.5, region: [0, 0, 0, 4], request: "empty" });
        this.checks.push(t_true(!zero.ok && zero.error.contains("between 0 and 1"), "a zero luma threshold is refused: " + zero));
        this.checks.push(t_true(!empty.ok && empty.error.contains("positive"), "an empty region is refused: " + empty));
        let outside = cmd("MeasureScreenshot", #{ threshold: 0.5, region: [100000, 100000, 4, 4], request: "outside" });
        let busy = cmd("MeasureScreenshot", #{ threshold: 0.5, request: "busy" });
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
        this.waited = 0;
        return;
    }
    if this.phase == "hide" {
        if this.waited < 10 { return; }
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
