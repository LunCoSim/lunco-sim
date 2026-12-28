// @timing presentation
// The Scout's mast follows the physical auxiliary keys while Scout is
// possessed, also after the operator pressed a runtime UI button (the Twin
// navigation panel's "Stop"). A pointer press focuses that button; only a text
// field or keyboard-navigated focus may take the keys from the vehicle.
// Keys come from the controller-owned bindings, so the test presses whatever
// key `auxiliary_*` is bound to. Each axis turns away from the limit the mast
// starts nearest, so an earlier session's pose does not hide the motion.
// Negative case: the same key leaves the mast still once Scout is released.
// Run on the open Crater Cup demo with `RunScenarioAsset`.
const TEST_SCENE = "scenes/luncosim/crater_cup.usda";
const AVATAR = "/World/Avatar";
const SCOUT = "/World/Scout";
const MAST_CAMERA = "/World/Scout/Turret/Head/MastCam";
const NAVIGATION = "twin-navigation";
const HOLD_S = 0.8;

fn simulation_dependencies(me, ctx) {
    #{modelica_entities: [find_path(SCOUT)], entity_reads: [find_path(SCOUT), find_path(MAST_CAMERA)],
      entity_writes: [find_path(SCOUT)], query_reads: ["GetReadiness", "ReadPorts"], required_inputs: []}
}

fn require(result) { if !result.ok { throw result.to_string(); } }

// The window serves the resolved bindings; the simulation requests them.
fn bound_key(bindings, intent) {
    for entry in bindings.effective_intents {
        if entry.name == intent && entry.keys.len() > 0 { return entry.keys[0]; }
    }
    throw "no key is bound to " + intent;
}

fn port(name) {
    for p in query("ReadPorts", #{api_id: find_path(SCOUT), port_names: [name]}).ports {
        if p.direction == "in" && p.name == name && p.metadata.source == "input surface" { return p.value; }
    }
    ()
}

// Horizontal and vertical angle of the mast camera's view in the chassis frame.
fn mast_angles() {
    let camera = world_forward(find_path(MAST_CAMERA));
    let chassis = world_forward(find_path(SCOUT));
    let up = world_up(find_path(SCOUT));
    let cross = [chassis[1] * camera[2] - chassis[2] * camera[1],
                 chassis[2] * camera[0] - chassis[0] * camera[2],
                 chassis[0] * camera[1] - chassis[1] * camera[0]];
    let sine = cross[0] * up[0] + cross[1] * up[1] + cross[2] * up[2];
    let cosine = chassis[0] * camera[0] + chassis[1] * camera[1] + chassis[2] * camera[2];
    let elevation = camera[0] * up[0] + camera[1] * up[1] + camera[2] * up[2];
    #{yaw: sine.atan(cosine), pitch: elevation.asin()}
}

fn now() { clock_snapshot().world_sim_s }

fn possess(me) {
    this.checks = [];
    this.scout = find_path(SCOUT);
    let bindings = query_answer(this.bindings).data;
    this.keys = #{pan_right: bound_key(bindings, "auxiliary_4"), pan_left: bound_key(bindings, "auxiliary_3"),
                  tilt_up: bound_key(bindings, "auxiliary_1"), tilt_down: bound_key(bindings, "auxiliary_2")};
    require(cmd("AcquireControl", #{target: this.scout, bind_camera: true}));
}

fn press_panel_button(me) {
    require(cmd("PressRuntimeUiNode", #{surface: NAVIGATION, label: "Stop"}));
}

// The dashboard follows the possession on a later event, so the check waits up
// to two seconds for it.
fn check_instructions(me) {
    let result = this.window_command("guided_hud", "InspectGuidedHud", #{});
    if result == () { return false; }
    require(result);
    if !("since" in this) { this.since = now(); }
    let scout_hint = result.data.cards.some(|card| card.visible && card.hint.contains("Scout")
        && card.hint.contains("/3") && card.hint.contains("Tilt") && card.hint.contains("Pan"));
    let agrees = scout_hint == is_controlled(this.scout);
    if !agrees && now() - this.since < 2.0 { return false; }
    this.remove("since");
    this.checks.push(t_true(agrees,
        "sample progress and mast controls appear together only while driving Scout: "
            + result.data.cards.map(|card| card.hint)));
    true
}

fn press_keys(me) {
    this.checks.push(t_true(is_controlled(this.scout), "Scout is possessed"));
    this.start = mast_angles();
    // Positive azimuth turns the mast left (yaw up); positive elevation tilts up.
    this.pan_sign = if this.start.yaw > 0.0 { -1.0 } else { 1.0 };
    this.tilt_sign = if this.start.pitch > 0.0 { -1.0 } else { 1.0 };
    this.pan_key = if this.pan_sign > 0.0 { this.keys.pan_left } else { this.keys.pan_right };
    this.tilt_key = if this.tilt_sign > 0.0 { this.keys.tilt_up } else { this.keys.tilt_down };
    input_focus(true);
    input_key_press(this.pan_key);
    input_key_press(this.tilt_key);
    this.mark = now();
}

fn check_turn(me) {
    let azimuth = port("azimuth");
    let elevation = port("elevation");
    let turned = mast_angles();
    input_key_release(this.pan_key);
    input_key_release(this.tilt_key);
    this.checks.push(t_true(azimuth == this.pan_sign && elevation == this.tilt_sign,
        "after a panel button press the " + this.pan_key + "/" + this.tilt_key
            + " keys still drive the mast inputs (azimuth " + azimuth + ", elevation " + elevation + ")"));
    this.checks.push(t_true(this.pan_sign * (turned.yaw - this.start.yaw) > 0.2
            && this.tilt_sign * (turned.pitch - this.start.pitch) > 0.15,
        "the mast camera pans and tilts: " + this.start + " -> " + turned));
    this.mark = now();
}

fn release_scout(me) {
    this.checks.push(t_true(port("azimuth") == 0.0 && port("elevation") == 0.0,
        "releasing the keys returns the mast inputs to zero"));
    require(cmd("ReleaseControlSource", #{source: find_path(AVATAR)}));
}

fn press_free(me) {
    this.start = mast_angles();
    input_focus(true);
    input_key_press(this.pan_key);
    this.mark = now();
}

fn finish(me) {
    let after = mast_angles();
    input_key_release(this.pan_key);
    this.checks.push(t_true(!is_controlled(this.scout) && (after.yaw - this.start.yaw).abs() < 0.01,
        "without possession the same key leaves the mast still: " + this.start + " -> " + after));
    report_verdict(this.checks, "CRATER CUP MAST KEYS", "CRATER_CUP_MAST_KEYS");
}

fn task(me, ctx) {
    seq([wait_until(|m| query("GetReadiness").ready),
         once(|m| { this.bindings = request_query("InspectInputBindings", #{}); }),
         wait_until(|m| query_answer(this.bindings).status != "pending"),
         once(Fn("possess")),
         wait_until(|m| is_controlled(this.scout)), wait(0.3),
         wait_until(Fn("check_instructions")),
         once(Fn("press_panel_button")), wait(0.5),
         once(Fn("press_keys")),
         wait_until(|m| now() - this.mark > HOLD_S), once(Fn("check_turn")),
         wait_until(|m| now() - this.mark > 0.2), once(Fn("release_scout")),
         wait_until(|m| !is_controlled(this.scout)), wait(0.3),
         wait_until(Fn("check_instructions")),
         once(Fn("press_free")),
         wait_until(|m| now() - this.mark > HOLD_S), once(Fn("finish"))])
}
