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
//
// Position: `viewport_position` of the satellite is where the window draws it,
// with the celestial clock at 1x and at 1000x. The sphere is drawn unlit so
// that its whole disc shows, and the camera backs off from the default framing,
// which leaves the lower part of the disc under the status bar. The satellite
// stays well below the middle of the window, so a position that is only the
// middle of the view fails. A square around the reported position is measured
// with the sphere hidden, which gives the brightest pixel behind it, and then
// shown; the pixels brighter than the background are the disc, and the centre
// of their bounding box must lie within 1 pixel of the positions reported
// while the picture was taken. A position worked out from the simulation's
// pose of the current tick and the camera of an earlier frame fails here: the
// satellite covers about 126 m in one tick and the camera is a few metres
// from it, so that position is behind the camera or far outside the window.
const TEST_KIND = "editor";
// Each phase is bounded in window frames, one per answered window read:
// simulated time runs far ahead of the window that captures.
const MAX_PHASE_FRAMES = 600;
// View the reported position is checked in: far enough that the whole disc and
// the square around it lie clear of the window's bars, and aimed above the
// satellite, which puts it about 200 pixels below the middle.
const VIEW_M = 4.0;
const AIM_ABOVE_M = 0.25;
// Half the side of the measured square, in physical pixels.
const HALF_PX = 150.0;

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
    this.frame_px = [];
    this.scale = 1.0;
    this.rate_index = 0;
    this.region = [];
    this.background = 0.0;
    this.peak = 0.0;
    this.span = ();
}

// Celestial clock rates the reported position is checked at.
fn rates() { [1.0, 1000.0] }

fn body() { find("/OrbitFollow/Sat/Body") }

fn rate_label() { "celestial clock " + rates()[this.rate_index] + "x" }

fn clamped(value, low, high) {
    if value < low { low } else if value > high { high } else { value }
}

// How far `value` lies outside `low..high`.
fn outside(value, low, high) {
    if value < low { low - value } else if value > high { value - high } else { 0.0 }
}

// Measure the square around the reported position. True once the capture is
// admitted; its result arrives as an event.
fn measure_region(token, threshold) {
    let r = this.answer("measure_" + token, "MeasureScreenshot",
        #{ threshold: threshold, region: this.region, request: token });
    if r == () { return false; }
    if !r.ok { this.finish("MeasureScreenshot " + token + " refused: " + r.error); }
    r.ok
}

// The measurement `token`, or () while it is pending. A failed capture ends
// the test.
fn measured(token) {
    if this.failed.contains(token) {
        this.finish("MeasureScreenshot " + token + " failed: " + this.failed[token]);
        return ();
    }
    if this.measures.contains(token) { this.measures[token] } else { () }
}

// Widen the range of positions reported while a picture is taken.
fn track_position() {
    let at = viewport_position(this.body());
    if at == () { return; }
    if this.span == () { this.span = [at[0], at[1], at[0], at[1]]; return; }
    if at[0] < this.span[0] { this.span[0] = at[0]; }
    if at[1] < this.span[1] { this.span[1] = at[1]; }
    if at[0] > this.span[2] { this.span[2] = at[0]; }
    if at[1] > this.span[3] { this.span[3] = at[1]; }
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
        if !this.set_body_visible(true) { return; }
        this.frame_px = [shown.width, shown.height];
        this.phase = "flat";
        return;
    }
    if this.phase == "flat" {
        let white = cmd("SetObjectProperty", #{ entity_id: this.body(), property: "base_color", value: "1,1,1" });
        let unlit = cmd("SetObjectProperty", #{ entity_id: this.body(), property: "unlit", value: "true" });
        if !white.ok || !unlit.ok { this.finish("SetObjectProperty refused: " + white + " " + unlit); return; }
        let view = this.answer("view", "SetCameraFollow", #{ distance_m: VIEW_M, height_m: AIM_ABOVE_M });
        if view == () { return; }
        if !view.ok { this.finish("SetCameraFollow refused: " + view.error); return; }
        this.phase = "window";
        return;
    }
    if this.phase == "window" {
        // `viewport_position` is in logical pixels and the picture in physical ones.
        let ui = this.answer("window", "InspectRuntimeUiNodes", #{ surface: "orbit-follow-none" });
        if ui == () { return; }
        if !ui.ok || ui.data.window == () { this.finish("the window size is not readable: " + ui); return; }
        this.scale = this.frame_px[0].to_float() / ui.data.window[0];
        this.phase = "rate";
        return;
    }
    if this.phase == "rate" {
        let rate = rates()[this.rate_index];
        let set = cmd("SetCelestialClock", #{ scale: rate });
        if !set.ok { this.finish("SetCelestialClock " + rate + " refused: " + set.error); return; }
        this.phase = "locate";
        return;
    }
    if this.phase == "locate" {
        // Every call renews the request the window answers.
        let at = viewport_position(this.body());
        // Let the view settle at this rate.
        if this.frames < 60 { return; }
        if at == () {
            if this.frames > 300 {
                this.finish(this.rate_label() + ": viewport_position gives no position for the followed satellite");
            }
            return;
        }
        let w = this.frame_px[0].to_float();
        let h = this.frame_px[1].to_float();
        let cx = at[0] * this.scale;
        let cy = at[1] * this.scale;
        if cx < 0.0 || cy < 0.0 || cx >= w || cy >= h {
            this.finish(this.rate_label() + ": viewport_position puts the followed satellite at " + at
                + ", outside the " + w + " x " + h + " window that shows it");
            return;
        }
        let x0 = clamped(cx - HALF_PX, 0.0, w - 1.0).to_int();
        let y0 = clamped(cy - HALF_PX, 0.0, h - 1.0).to_int();
        let x1 = clamped(cx + HALF_PX, 1.0, w).to_int();
        let y1 = clamped(cy + HALF_PX, 1.0, h).to_int();
        this.region = [x0, y0, x1 - x0, y1 - y0];
        if !this.set_body_visible(false) { return; }
        this.phase = "background";
        return;
    }
    if this.phase == "background" {
        let token = "background" + this.rate_index;
        let at = viewport_position(this.body());
        if this.frames < 10 { return; }
        if !this.measure_region(token, 0.05) { return; }
        let m = this.measured(token);
        if m == () { return; }
        this.checks.push(t_true(at == (), this.rate_label() + ": a hidden part has no viewport position: " + at));
        this.background = m.max_luma;
        if !this.set_body_visible(true) { return; }
        this.phase = "peak";
        return;
    }
    if this.phase == "peak" {
        let token = "peak" + this.rate_index;
        viewport_position(this.body());
        if this.frames < 10 { return; }
        if !this.measure_region(token, 0.05) { return; }
        let m = this.measured(token);
        if m == () { return; }
        this.peak = m.max_luma;
        if this.peak < this.background + 0.1 {
            this.finish(this.rate_label() + ": the satellite (luma " + this.peak
                + ") is not brighter than what lies behind it (luma " + this.background + ") in region " + this.region);
            return;
        }
        this.span = ();
        this.phase = "part";
        return;
    }
    if this.phase == "part" {
        let token = "part" + this.rate_index;
        this.track_position();
        if this.frames < 10 { return; }
        // The disc is evenly lit, so a level near its own leaves out what
        // passes behind it while the clock runs fast.
        if !this.measure_region(token, this.background + 0.8 * (this.peak - this.background)) { return; }
        let m = this.measured(token);
        if m == () { return; }
        if !("lit_bbox" in m) || this.span == () {
            this.finish(this.rate_label() + ": no satellite is drawn around the reported position; region "
                + this.region + ", reported " + this.span);
            return;
        }
        let box = m.lit_bbox;
        let drawn_x = (this.region[0] + box[0]).to_float() + box[2].to_float() / 2.0;
        let drawn_y = (this.region[1] + box[1]).to_float() + box[3].to_float() / 2.0;
        let low_x = this.span[0] * this.scale;
        let low_y = this.span[1] * this.scale;
        let high_x = this.span[2] * this.scale;
        let high_y = this.span[3] * this.scale;
        let off_x = outside(drawn_x, low_x, high_x);
        let off_y = outside(drawn_y, low_y, high_y);
        let facts = "drawn centre (" + drawn_x + ", " + drawn_y + "), reported x " + low_x + ".." + high_x
            + ", y " + low_y + ".." + high_y + ", disc " + box[2] + " x " + box[3] + " px in region " + this.region;
        this.checks.push(t_true(box[0] > 0 && box[1] > 0
                && box[0] + box[2] < this.region[2] && box[1] + box[3] < this.region[3],
            this.rate_label() + ": the whole disc lies inside the measured square: " + facts));
        this.checks.push(t_true(high_x - low_x <= box[2].to_float() && high_y - low_y <= box[3].to_float(),
            this.rate_label() + ": the reported position moves less than the disc while the picture is taken: " + facts));
        this.checks.push(t_true(off_x <= 1.0 && off_y <= 1.0,
            this.rate_label() + ": viewport_position is the centre of the drawn satellite within 1 pixel, off by ("
            + off_x + ", " + off_y + "): " + facts));
        this.rate_index += 1;
        if this.rate_index < rates().len() { this.phase = "rate"; return; }
        cmd("SetCelestialClock", #{ scale: 1.0 });
        this.finish("");
    }
}
