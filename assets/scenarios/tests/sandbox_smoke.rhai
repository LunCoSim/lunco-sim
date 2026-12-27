// ── Sandbox smoke contract ──────────────────────────────────────────────────
//
// `sandbox_scene.usda` is an interactive arena. It deliberately has no
// scenario and therefore correctly returns NO-VERDICT when passed directly to
// `luncosim test`; loading an arena is not a test assertion. This script is the
// explicit release/CI contract for the same composed scene.
//
// It checks independent, observable invariants:
//   * the Modelica oscillator compiled and published a real signal, and the
//     Modelica amplifier wired to it published that signal times its gain;
//   * both balloons run their Modelica plant, which gives no lift in vacuum;
//   * the fixed-joint demo retained its authored separation;
//   * the composed mount-frame demo and cosim sink have live world positions.
// Every program of the arena is Modelica, so all of them run in every build.

const WAIT_S = 30.0;
// More than one period of the 1 Hz oscillator, so its peak is seen.
const OBSERVE_S = 1.5;

fn simulation_dependencies(me, ctx) {
    let rovers = [
        find_path("/SandboxScene/Skid_Raycast_1"),
        find_path("/SandboxScene/Skid_Raycast_2"),
        find_path("/SandboxScene/Skid_Physical_1"),
        find_path("/SandboxScene/Ackermann_Raycast_1"),
        find_path("/SandboxScene/Ackermann_Physical_1"),
        find_path("/SandboxScene/Skid_Battery_Thermal_1"),
    ];
    let reads = [
        find_path("/SandboxScene/CosimTarget"),
        find_path("/SandboxScene/JointTestA"),
        find_path("/SandboxScene/JointTestB"),
        find_path("/SandboxScene/Base/Arm"),
    ];
    for rover in rovers {
        for descendant in vessel_descendants(rover) { reads.push(descendant); }
    }
    #{
        modelica_entities: [
            find_path("/SandboxScene/Oscillator"),
            find_path("/SandboxScene/Amplifier"),
            find_path("/SandboxScene/RedBalloon/Plant"),
            find_path("/SandboxScene/GreenBalloon/Plant"),
            find_path("/SandboxScene/Skid_Raycast_1"),
            find_path("/SandboxScene/Skid_Raycast_2"),
            find_path("/SandboxScene/Skid_Physical_1"),
            find_path("/SandboxScene/Ackermann_Raycast_1"),
            find_path("/SandboxScene/Ackermann_Physical_1"),
            find_path("/SandboxScene/Skid_Battery_Thermal_1"),
        ],
        entity_reads: reads, entity_writes: [],
        query_reads: ["BindingStatus", "GeneratedModelicaSource", "ListUsdAssetMetadata", "QueryUsdPrim"],
        required_inputs: [],
    }
}

fn query_ok(record) {
    record != () && record.ok != false
}

fn close_vec(actual, expected, tolerance) {
    if actual == () || expected == () || actual.len() != expected.len() {
        return false;
    }
    for i in 0..actual.len() {
        if (actual[i] - expected[i]).abs() > tolerance { return false; }
    }
    true
}

fn rover_topology_ok(path) {
    let record = query("QueryUsdPrim", #{ path: path, topology: true });
    if !query_ok(record) || record.topology == () { return false; }
    if record.topology.selection.scope != path
        || record.topology.projection.source != "live_stage"
        || record.topology.binding.rigid_body != true
        || record.topology.parts == () {
        return false;
    }
    let chassis = false;
    for part in record.topology.parts {
        if part.path == path + "/Chassis" {
            chassis = part.visual == true && part.collider == true
                && part.collision_enabled == true
                && part.body_owner == path;
        }
    }
    chassis
}

fn rover_contract(path, expected_raycast, expected_physical) {
    let entity = find_path(path);
    if entity == () || entity < 0 { return false; }
    let wheels = vessel_wheel_summary(entity);
    let controls = get(entity, "throttle") != ()
        && get(entity, "steer") != ()
        && get(entity, "brake") != ()
        && get(entity, "drive_left") != ()
        && get(entity, "drive_right") != ();
    // Expected wheel, `components/mobility/suspensions/standard.usda`, and
    // default `components/mobility/tires/regolith.usda` values.
    let wheel_match = vessel_wheels_match(entity, expected_raycast, expected_physical,
        0.4, 0.7, 6000.0, 1200.0, 0.6);
    let topology_match = rover_topology_ok(path);
    let counts_match = wheels.raycast == expected_raycast
        && wheels.physical == expected_physical
        && wheels.wheels == expected_raycast + expected_physical;
    let dimensions_match = if expected_raycast > 0 {
            wheels.raycast_radius != ()
                && wheels.suspension_rest != ()
                && wheels.suspension_spring != ()
                && wheels.suspension_damping != ()
        } else {
            wheels.physical_radius != ()
        };
    print("[sandbox-smoke] detail " + path + " wheels=" + wheels.wheels
        + " raycast=" + wheels.raycast + " physical=" + wheels.physical
        + " counts=" + counts_match + " dimensions=" + dimensions_match
        + " match=" + wheel_match + " controls=" + controls
        + " topology=" + topology_match);
    counts_match && dimensions_match && wheel_match && controls && topology_match
}

// Composed USD migration contract. This is intentionally authored beside the
// sandbox scene-test rather than in a Rust integration target: it checks the
// same public QueryUsdPrim surface that users, tools, and other scripts see.
// The generic reader itself is covered by in-memory tests in usd-bevy-core;
// this function owns only the shipped rover's composition facts.
fn composition_contract() {
    let reference_paths = [
        "/SandboxScene/Skid_Raycast_1",
        "/SandboxScene/Skid_Raycast_1/Chassis",
        "/SandboxScene/Skid_Raycast_1/Suspension_FL/Wheel_FL",
        "/SandboxScene/Skid_Raycast_1/Suspension_RR/Wheel_RR",
    ];
    let references_ok = true;
    for path in reference_paths {
        references_ok = references_ok && query_ok(query("QueryUsdPrim", #{ path: path }));
    }

    let physical = query("QueryUsdPrim", #{
        path: "/SandboxScene/Skid_Physical_1",
        schemas: true,
    });
    let physical_schemas_ok = query_ok(physical)
        && physical.api_schemas.contains("PhysicsArticulationRootAPI")
        && physical.api_schemas.contains("PhysxVehicleContextAPI");

    let physical_hinge = query("QueryUsdPrim", #{
        path: "/SandboxScene/Skid_Physical_1/Wheel_FL_Hinge",
        rels: ["physics:body1"],
    });
    let hinge_target_ok = query_ok(physical_hinge)
        && physical_hinge.relationships["physics:body1"] ==
            ["/SandboxScene/Skid_Physical_1/Suspension_FL/Wheel_FL"];

    let raycast_root = query("QueryUsdPrim", #{
        path: "/SandboxScene/Skid_Raycast_1",
        children: true,
        schemas: true,
    });
    let root_children_ok = query_ok(raycast_root)
        && raycast_root.api_schemas.contains("PhysxVehicleContextAPI");
    if root_children_ok {
        for path in [
            "/SandboxScene/Skid_Raycast_1/Chassis",
            "/SandboxScene/Skid_Raycast_1/Suspension_FL",
            "/SandboxScene/Skid_Raycast_1/Suspension_FR",
            "/SandboxScene/Skid_Raycast_1/Suspension_RL",
            "/SandboxScene/Skid_Raycast_1/Suspension_RR",
        ] {
            root_children_ok = root_children_ok && raycast_root.children.contains(path);
        }
    }

    let wheel_params_ok = true;
    for suffix in ["FL", "FR", "RL", "RR"] {
        let path = "/SandboxScene/Skid_Raycast_1/Suspension_" + suffix + "/Wheel_" + suffix;
        let wheel = query("QueryUsdPrim", #{
            path: path,
            attrs: ["radius", "physxVehicleSuspension:springStrength"],
        });
        wheel_params_ok = wheel_params_ok && query_ok(wheel)
            && wheel.attrs["radius"] == 0.4
            && wheel.attrs["physxVehicleSuspension:springStrength"] == 6000.0;
    }

    let variant_contract_ok = true;
    for suffix in ["FL", "FR", "RL", "RR"] {
        let physical_hinge = query("QueryUsdPrim", #{
            path: "/SandboxScene/Skid_Physical_1/Wheel_" + suffix + "_Hinge",
            rels: ["physics:body1"],
        });
        let expected_body = "/SandboxScene/Skid_Physical_1/Suspension_" + suffix
            + "/Wheel_" + suffix;
        let physical_mount = query("QueryUsdPrim", #{
            path: "/SandboxScene/Skid_Physical_1/Suspension_" + suffix,
            attrs: ["xformOp:translate"],
        });
        let raycast_mount = query("QueryUsdPrim", #{
            path: "/SandboxScene/Skid_Raycast_1/Suspension_" + suffix,
            attrs: ["xformOp:translate"],
        });
        variant_contract_ok = variant_contract_ok
            && query_ok(physical_hinge)
            && physical_hinge.relationships["physics:body1"] == [expected_body]
            && query_ok(physical_mount)
            && query_ok(raycast_mount)
            && physical_mount.attrs["xformOp:translate"][1] == -0.65
            && raycast_mount.attrs["xformOp:translate"][1] == -0.65;
    }

    let raycast_hinge = query("QueryUsdPrim", #{
        path: "/SandboxScene/Skid_Raycast_1/Wheel_FL_Hinge",
    });
    let raycast_has_no_joints = !query_ok(raycast_hinge);

    print("[sandbox-smoke] composition refs=" + references_ok
        + " schemas=" + physical_schemas_ok
        + " hinge=" + hinge_target_ok
        + " children=" + root_children_ok
        + " wheel_params=" + wheel_params_ok
        + " variants=" + variant_contract_ok
        + " raycast_no_joints=" + raycast_has_no_joints);

    references_ok && physical_schemas_ok && hinge_target_ok && root_children_ok
        && wheel_params_ok && variant_contract_ok && raycast_has_no_joints
}

fn wiring_contract() {
    let generated = query("GeneratedModelicaSource", #{
        network_root: "/SandboxScene/Skid_Battery_Thermal_1",
    });
    let network = false;
    if generated != () && generated.networks != () && generated.networks.len() == 1 {
        let n = generated.networks[0];
        network = n.projection_error == ()
            && n.boundary_inputs.contains("throttle")
            && n.boundary_inputs.contains("steer")
            && n.boundary_outputs.contains("soc")
            && n.members.len() >= 5;
    }
    let binding = query("BindingStatus");
    let oscillator_to_amplifier = false;
    let amplifier_to_target = false;
    if query_ok(binding) && binding.connections != () {
        for edge in binding.connections {
            if edge.source.usd_path == "/SandboxScene/Oscillator"
                && edge.source_port == "signal"
                && edge.sink.usd_path == "/SandboxScene/Amplifier"
                && edge.sink_port == "signal" {
                oscillator_to_amplifier = true;
            }
            if edge.source.usd_path == "/SandboxScene/Amplifier"
                && edge.source_port == "scaled"
                && edge.sink.usd_path == "/SandboxScene/CosimTarget"
                && edge.sink_port == "force_y" {
                amplifier_to_target = true;
            }
        }
    }
    network && oscillator_to_amplifier && amplifier_to_target
}

// The Scenarios menu and scripts consume the same USD `doc` projection. Keep
// the shipped sandbox scenes authored and discoverable without a Rust test
// walking the asset directory behind the production catalog's back.
fn asset_metadata_contract() {
    let metadata = query("ListUsdAssetMetadata", #{ prefix: "scenes/luncosim/" });
    if metadata == () || metadata.ready != true { return false; }
    let checked = 0;
    for entry in metadata.entries {
        if entry.read_ok != true || entry.parse_ok != true {
            let detail = if entry.read_error != () { entry.read_error } else { entry.parse_error };
            print("[sandbox-smoke] invalid USD " + entry.path + ": " + detail);
            return false;
        }
        checked += 1;
        if entry.description == () || entry.description.len() == 0 {
            print("[sandbox-smoke] no `doc` on the default prim of " + entry.path);
            return false;
        }
    }
    to_int(metadata.total) >= 50 && checked >= 4
}

fn scene_contract() {
    let ground = query("QueryUsdPrim", #{
        path: "/SandboxScene/Ground",
        attrs: ["xformOp:scale", "physics:collisionEnabled"],
    });
    let ramp = query("QueryUsdPrim", #{
        path: "/SandboxScene/Ramp",
        attrs: ["xformOp:translate", "xformOp:scale", "physics:collisionEnabled"],
    });
    let piston = query("QueryUsdPrim", #{
        path: "/SandboxScene/Skid_Raycast_1/Suspension_FL/Wheel_FL/SuspensionPiston",
        attrs: ["lunco:suspensionVisual:role"],
    });
    let spring = query("QueryUsdPrim", #{
        path: "/SandboxScene/Skid_Raycast_1/Suspension_FL/Wheel_FL/SuspensionSpring",
        attrs: ["lunco:suspensionVisual:role"],
    });
    let casing = query("QueryUsdPrim", #{
        path: "/SandboxScene/Skid_Raycast_1/Suspension_FL/Wheel_FL/SuspensionCasing",
        attrs: ["lunco:suspensionVisual:role"],
    });
    let livery = query("QueryUsdPrim", #{
        path: "/SandboxScene/Skid_Raycast_1/Chassis",
        attrs: ["primvars:displayColor"],
    });
    let roots = [
        ["/SandboxScene/Skid_Raycast_1", 4, 0],
        ["/SandboxScene/Skid_Raycast_2", 4, 0],
        ["/SandboxScene/Skid_Physical_1", 0, 4],
        ["/SandboxScene/Ackermann_Raycast_1", 4, 0],
        ["/SandboxScene/Ackermann_Physical_1", 0, 4],
        ["/SandboxScene/Skid_Battery_Thermal_1", 4, 0],
    ];
    let rovers = true;
    for spec in roots {
        let rover_ok = rover_contract(spec[0], spec[1], spec[2]);
        print("[sandbox-smoke] rover " + spec[0] + "=" + rover_ok);
        rovers = rovers && rover_ok;
    }
    let ground_ok = query_ok(ground) && ground.attrs["physics:collisionEnabled"] == true
        && close_vec(ground.attrs["xformOp:scale"], [4000.0, 1.0, 4000.0], 0.001);
    let ramp_ok = query_ok(ramp) && ramp.attrs["physics:collisionEnabled"] == true
        && close_vec(ramp.attrs["xformOp:translate"], [25.0, 7.91, 0.0], 0.001)
        && close_vec(ramp.attrs["xformOp:scale"], [60.0, 2.0, 80.0], 0.001);
    let suspension_visuals_ok = query_ok(piston) && query_ok(spring) && query_ok(casing)
        && piston.attrs["lunco:suspensionVisual:role"] == "piston"
        && spring.attrs["lunco:suspensionVisual:role"] == "spring"
        && casing.attrs["lunco:suspensionVisual:role"] == "casing";
    let livery_color = if query_ok(livery) { livery.attrs["primvars:displayColor"] } else { () };
    let livery_ok = livery_color != () && livery_color.len() == 1
        && close_vec(livery_color[0], [0.85, 0.15, 0.12], 0.001);
    let asset_metadata_ok = asset_metadata_contract();
    let wiring_ok = wiring_contract();
    let composition_ok = composition_contract();
    print("[sandbox-smoke] asset_metadata=" + asset_metadata_ok);
    print("[sandbox-smoke] ground=" + ground_ok + " ramp=" + ramp_ok
        + " rovers=" + rovers + " suspension_visuals=" + suspension_visuals_ok
        + " livery=" + livery_ok + " wiring=" + wiring_ok
        + " composition=" + composition_ok);
    ground_ok && ramp_ok && rovers && suspension_visuals_ok && livery_ok
        && wiring_ok && composition_ok && asset_metadata_ok
}

fn on_start(me, ctx) {
    this.t = 0.0;
    this.done = false;
    this.osc = find_path("/SandboxScene/Oscillator");
    this.amp = find_path("/SandboxScene/Amplifier");
    this.red_plant = find_path("/SandboxScene/RedBalloon/Plant");
    this.green_plant = find_path("/SandboxScene/GreenBalloon/Plant");
    this.max_scaled = 0.0;
    this.target = find_path("/SandboxScene/CosimTarget");
    this.joint_a = find_path("/SandboxScene/JointTestA");
    this.joint_b = find_path("/SandboxScene/JointTestB");
    this.base = find_path("/SandboxScene/Base");
    this.arm = find_path("/SandboxScene/Base/Arm");
    this.scene_checked = false;
    print("[sandbox-smoke] ── composed arena smoke contract ─────────────");
}

fn fail(message) {
    this.done = true;
    fail_fast(message, "SANDBOX SMOKE", "SANDBOX_SMOKE");
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.t += dt();

    if this.osc < 0 || this.amp < 0 || this.red_plant < 0 || this.green_plant < 0 ||
       this.target < 0 || this.joint_a < 0 ||
       this.joint_b < 0 || this.base < 0 || this.arm < 0 {
        fail("required composed prim missing from sandbox smoke scene");
        return;
    }

    let signal = get(this.osc, "signal");
    if signal == () {
        if this.t >= WAIT_S {
            fail("Modelica oscillator did not publish `signal` within " + WAIT_S + "s");
        }
        return;
    }
    let scaled = get(this.amp, "scaled");
    if scaled != () { this.max_scaled = max(this.max_scaled, scaled); }
    if this.t < OBSERVE_S { return; }

    this.scene_checked = scene_contract();
    this.done = true;
    verdict(#{
        signal: signal,
        max_scaled: this.max_scaled,
        red_force: get(this.red_plant, "netForce"),
        red_temperature: get(this.red_plant, "temperature"),
        green_force: get(this.green_plant, "netForce"),
        green_temperature: get(this.green_plant, "temperature"),
        target_pos: world_pos(this.target),
        joint_a_pos: world_pos(this.joint_a),
        joint_b_pos: world_pos(this.joint_b),
        arm_pos: world_pos(this.arm),
        joint_gap: distance(this.joint_a, this.joint_b),
        scene_contract: this.scene_checked,
    });
}

fn verdict(s) {
    let f = [];
    f.push(t_range(s.signal, -1.01, 1.01,
        "Modelica oscillator signal outside authored amplitude"));
    f.push(t_range(s.max_scaled, 49.0, 51.0,
        "Modelica amplifier peak is not its gain times the oscillator amplitude"));
    f.push(t_range(s.red_force, 0.0, 0.0,
        "RedBalloon lift in vacuum"));
    f.push(t_range(s.red_temperature, 280.0, 289.0,
        "RedBalloon plant did not solve its profile temperature"));
    f.push(t_range(s.green_force, 0.0, 0.0,
        "GreenBalloon lift in vacuum"));
    f.push(t_range(s.green_temperature, 280.0, 289.0,
        "GreenBalloon plant did not solve its profile temperature"));
    f.push(t_bounded(s.target_pos, 1000.0,
        "cosim target left the composed arena"));
    f.push(t_bounded(s.joint_a_pos, 1000.0,
        "fixed-joint body A has no finite world position"));
    f.push(t_bounded(s.joint_b_pos, 1000.0,
        "fixed-joint body B has no finite world position"));
    f.push(t_bounded(s.arm_pos, 1000.0,
        "mounted arm has no finite world position"));
    f.push(t_rel(s.joint_gap, 3.0, 5.0,
        "fixed-joint bodies lost their authored 3 m separation"));
    f.push(t_true(s.scene_contract,
        "sandbox USD topology, rover composition, wheel realization, authored collision, " +
        "or Modelica wiring did not survive the production projection"));

    print("[sandbox-smoke] ── results ─────────────────────────────────");
    print("[sandbox-smoke]   oscillator signal = " + r4(s.signal));
    print("[sandbox-smoke]   amplifier peak     = " + r4(s.max_scaled) + " N");
    print("[sandbox-smoke]   fixed-joint gap    = " + r4(s.joint_gap) + " m");
    report_verdict(f, "SANDBOX SMOKE", "SANDBOX_SMOKE");
}
