import "lunco://scripting/tools/engineering_units" as engineering_units;
// Drive both lanes against the same physics and scoring scripts shipped in the demo.

// The CraterWorks array's rated output: 18 m^2 at 24 % efficiency under the
// 1361 W/m^2 solar constant (LunCo.Electrical.SolarPanel peak_power_rating_w).
// An array aimed at the sun reaches it; the flat array sees sin(elevation).
const ARRAY_RATED_W = 18.0 * 0.24 * 1361.0;

fn simulation_dependencies(me, ctx) {
    let scout = find_path("/World/Scout");
    let comet = find_path("/World/Comet");
    let line = find_path("/World/Works/PackingLine");
    #{modelica_entities: [scout, comet, line, find_path("/World/RelayPlant")],
      entity_reads: [scout, comet, line, find_path("/World/Judge/DropBall"), find_path("/World/Works/Shuttle"),
        find_path("/World/Works/SealerArm"), find_path("/World/Works/Array"), find_path("/World/RelayPlant"),
        find_path("/World/Scout/Turret/Head/MastCam"), find_path("/World/Scout/TiltJoint"), find_path("/World/Scout/PanJoint")],
      entity_writes: [scout, comet, line], query_reads: ["QueryUsdPrims", "ListTelemetryChannels", "QueryPhysicsState"], required_inputs: []}
}

fn on_start(me, ctx) {
    this.scout = find_path("/World/Scout");
    this.comet = find_path("/World/Comet");
    this.line = find_path("/World/Works/PackingLine");
    this.arm = find_path("/World/Works/SealerArm");
    this.shuttle = find_path("/World/Works/Shuttle");
    this.sealed = 0;
    this.tote_motion = 0.0;
    this.released = false;
    this.max_overlap = 0.0;
    this.max_offset = 0.0;
    this.max_mass_error = 0.0;
    let steering = query("QueryUsdPrims", #{
        paths: ["/World/Comet/Drivetrain", "/World/Comet/Steering_FL_Hinge", "/World/Comet/Steering_FR_Hinge"],
        attrs: ["inputs:max_heading", "physics:upperLimit", "physics:lowerLimit"],
    });
    this.max_heading = steering.records[0].attrs["inputs:max_heading"];
    this.left_stop = steering.records[1].attrs["physics:upperLimit"] * PI() / 180.0;
    this.right_stop = steering.records[2].attrs["physics:lowerLimit"] * PI() / 180.0;
    let idle=cmd("SetPorts",#{target:this.line,writes:[["line_enabled",0.0]]});
    if !idle.ok {throw idle.error;}
    this.stage = 0;
    this.elapsed = 0.0;
    this.claimed = false;
    this.driving = false;
    this.crest = false;
    this.scores = [];
    this.times = [];
    this.lock = 0;
    this.done = false;
    this.recent_samples = ();
}

fn on_event(me, evt, ctx) {
    if evt.name == "crater_cup.sample_recovered" { this.scores.push(evt.value); }
    if evt.name == "crater_cup.finish_seconds" { this.times.push(evt.value); }
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.elapsed += dt();
    if !this.claimed && this.elapsed > 0.45 {
        this.claimed = true;
        let claim = cmd("AcquireControl", #{target:this.scout,bind_camera:false});
        if !claim.ok { throw claim.error; }
    }
    if !this.driving && this.elapsed > 1.0 {
        this.driving = true;
        for vehicle in [this.scout, this.comet] {
            let result = drive(vehicle, 1.0, 0.0);
            if !result.ok { throw result.error; }
        }
    }
    if this.stage == 0 && this.elapsed > 1.0 {
        this.flat = get(this.line, "solar_w");
        this.initial_tote = world_pos(this.shuttle);
        this.initial_mass = get(this.line, "packed_kg");
        this.camera0 = world_forward(find_path("/World/Scout/Turret/Head/MastCam"));
        let slew=cmd("SetPorts",#{target:this.scout,writes:[["azimuth",0.6],["elevation",0.4]]});
        if !slew.ok {throw slew.error;}
        let result = cmd("SetPorts", #{target:this.line,writes:[["target_tilt",0.907571211],["jog",1.0]]});
        if !result.ok { throw result.error; }
        this.stage = 1;
    }
    if this.stage > 0 {
        let stroke = vlen(vsub(world_pos(this.shuttle), this.initial_tote));
        // A jog can already be on the return stroke when the switch is released.
        if this.stage == 1 { this.tote_motion = max(this.tote_motion, stroke); }
        let pair = contact_debug(this.arm, this.shuttle);
        if pair == () { throw "Missing press contact evidence"; }
        this.max_overlap = max(this.max_overlap, pair.max_penetration);
        if pair.total_normal_impulse > 0.0 {
            let kg = get(this.line, "packed_kg");
            let pack = (kg / 2.0).round().to_int();
            let stop = if pack % 2 == 0 { 0.0 } else { 1.9 };
            this.max_offset = max(this.max_offset, (stroke - stop).abs());
            if this.released && pack == this.sealed + 1 {
                // Check mass at first load, before the strip is held under pressure.
                this.max_mass_error = max(this.max_mass_error, (kg - 2.0 * pack).abs());
                this.sealed = pack;
                this.released = false;
            }
        } else if pair.touching_pair_count == 0 && stroke > 0.5 && stroke < 1.4 {
            this.released = true;
        }
    }
    if this.stage == 1 && this.elapsed > 3.25 {
        this.max_w = get(this.line,"solar_w");
        this.camera1 = world_forward(find_path("/World/Scout/Turret/Head/MastCam"));
        this.production = get(this.line,"packed_kg");
        this.tilted = world_up(find_path("/World/Works/Array"))[1];
        let result = cmd("SetPorts", #{target:this.line,writes:[["jog",0.0]]});
        if !result.ok { throw result.error; }
        this.stage = 2;
    }
    if this.stage == 2 && this.elapsed > 5.0 {
        this.stopped_at = get(this.line,"packed_kg");
        this.stage = 3;
    }
    // Both full-lock keyboard commands run after the timed jump.
    if this.elapsed>17 && this.lock==0 {
        let turn=drive(this.comet,0.0,-1.0);
        if !turn.ok {throw turn.error;}
        this.lock=1;
    }
    if this.elapsed>18 && this.lock==1 {
        this.left_fl=get(this.comet,"heading_fl");this.left_fr=get(this.comet,"heading_fr");
        let turn=drive(this.comet,0.0,1.0);
        if !turn.ok {throw turn.error;}
        this.lock=2;
    }
    if this.elapsed>19 && this.lock==2 {
        this.right_fl=get(this.comet,"heading_fl");this.right_fr=get(this.comet,"heading_fr");
        this.lock=3;
    }
    let car = world_pos(this.comet);
    if car != () && car[2] < -12.0 && car[1] > 2.0 { this.crest = true; }
    if this.stage == 3 && this.elapsed > 7.0 {
        this.held_mass = get(this.line,"packed_kg");
        this.idle_w = get(this.line,"line_w");
        let result = cmd("SetPorts", #{target:this.line,writes:[["line_enabled",1.0]]});
        if !result.ok { throw result.error; }
        this.stage = 4;
    }
    // Samples received over the final second bound what the press may still hold.
    if this.recent_samples == () && this.elapsed > 30.0 {
        this.recent_samples = get(find_path("/World/RelayPlant"),"samples_kg");
    }
    if this.elapsed < 31.0 { return; }
    let samples = get(find_path("/World/RelayPlant"),"samples_kg");
    let received_last_second = samples - this.recent_samples;

    let remaining = [find_path("/World/Sample1"),find_path("/World/Sample2"),find_path("/World/Sample3")];
    let valid_scores = this.scores.contains(remaining[0]);
    for sample in this.scores {
        let index = remaining.index_of(sample);
        if index < 0 { valid_scores = false; } else { remaining.remove(index); }
    }
    let top = world_pos(find_path("/World/Judge/DropBall"));
    // The plant's Modelica `displayUnit` reaches the telemetry catalog beside the
    // stored unit, and the shared UCUM catalog converts between them.
    let plant = find_path("/World/RelayPlant");
    let units = #{};
    for name in ["battery_w", "process_w", "fuel_kg"] {
        for channel in query("ListTelemetryChannels", #{name: name}).channels {
            if channel.source == plant { units[name] = [channel.unit, channel.display_unit]; }
        }
    }
    let display_units = units.battery_w == ["W", "kW"] && units.process_w == ["W", "kW"]
        && units.fuel_kg == ["kg", ()]
        && engineering_units::convert_ucum(1250.0, "W", "kW") == 1.25
        && engineering_units::convert_ucum(1.0, "W", "kg") == ();
    print("Press loads " + this.sealed + ", largest onset error " + this.max_mass_error
        + " kg, registration error " + this.max_offset + " m, penetration " + this.max_overlap + " m");
    report_verdict([
        t_true((this.camera1[0]-this.camera0[0]).abs()>0.15 && (this.camera1[1]-this.camera0[1]).abs()>0.1,
            "Scout steers its optical axis in azimuth and elevation "+this.camera0+" to "+this.camera1),
        t_true(this.left_fl>this.left_fr && this.right_fr<this.right_fl &&
            (this.left_fl-this.max_heading).abs()<0.001 && (this.right_fr+this.max_heading).abs()<0.001 &&
            this.left_fl < this.left_stop && this.right_fr > this.right_stop,
            "Comet reaches its authored full-lock heading inside the mechanical stops in both directions"),
        t_true(this.flat > 3480 && this.flat < 3700 && this.max_w > 0.95 * ARRAY_RATED_W && this.max_w <= ARRAY_RATED_W + 0.1 && this.tilted < 0.72,
            "aiming the physical array raises terminal output from " + this.flat + " to " + this.max_w + " W, up.y=" + this.tilted),
        t_true(this.initial_mass == 0.0 && this.production > 1.8 && this.tote_motion > 1.845,
            "manual jog packs material and advances a tote, displacement " + this.tote_motion),
        t_true(this.sealed >= 12 && this.max_mass_error < 0.1,
            "press releases and seals alternating 2 kg packs, count " + this.sealed + ", maximum mass error " + this.max_mass_error),
        // A 300 mm platen must cover the full 190 mm strip.
        t_true(this.max_offset <= 0.055 && this.max_overlap <= 0.005,
            "seal under platen at contact, maximum offset " + this.max_offset + " m, overlap " + this.max_overlap + " m"),
        t_true((this.held_mass - this.stopped_at).abs() < 0.001 && this.idle_w < 0.001,
            "releasing the jog control holds delivered mass while the array stays live"),
        // The relay keeps delivering refinery samples to the same hopper, so
        // the line never idles completely: it packs the 24 kg batch and then
        // the samples as they arrive. The press drains its hopper with a 0.5 s
        // time constant, so keeping pace leaves less than the last second of
        // received samples waiting.
        t_true((get(this.line,"packed_kg") - 24.0 - samples).abs() < 0.03
                && get(this.line,"hopper_kg") < received_last_second + 0.001,
            "a full hopper delivers twelve 2 kg packs and keeps pace with received samples, hopper="
                + get(this.line,"hopper_kg") + " kg, last second " + received_last_second + " kg"),
        t_true(top != () && top[1] > 4.20 && top[1] < 4.40,
            "dropped test ball settles on the sieve lid at " + top),
        t_true(this.crest, "Comet clears the launch ramp"),
        t_true(valid_scores, "the first sample scores, each ball counts once, and the following rover cannot score"),
        t_true(this.times.len() == 1 && this.times[0] > 0.0 && this.times[0] < 6.0, "the two timing beams record a finish time"),
        t_true(display_units, "plant channels publish their Modelica display units and convert through the UCUM catalog: " + units),
    ], "CRATER CUP", "CRATER_CUP");
    this.done = true;
}
