// ── USD lint policy — the rules, in rhai ────────────────────────────────────
//
// Hook `lint.usd`, entry `lint_usd(facts)`. The authored application/Twin
// policy manifest installs this deterministic contract. Edit its authored
// source and reload that policy layer, then use RunLint against the selected
// composed stage. Inline non-deterministic bindings cannot replace it.
//
// ── WHAT A RULE MAY SEE ─────────────────────────────────────────────────────
//
// `facts` is a projection of the COMPOSED stage, built by
// `lunco-scene-validation` and the `lunco-usd-avian-lint` fact reader:
//
//   facts.bodies[]  #{ path, type, kinematic, simulated, collider,
//                      subtree_collider, host_body, jointed,
//                      collider_min, collider_max }
//       every prim applying `PhysicsRigidBodyAPI`. `host_body` is the nearest
//       ANCESTOR body ("" if none) and `jointed` says whether any joint names it.
//       `collider_min`/`collider_max` are WORLD-space bounds of everything the
//       body can touch the world with — `[x,y,z]`, or `[]` when unknown, which is
//       NOT the same as zero. They STOP AT A NESTED BODY: a leg's bounds do not
//       include the foot mounted on it, because that foot is its own body. Count
//       it and a leg looks like it reaches exactly as low as its own foot, which
//       is the question `sprung_foot_not_lowest` asks. They are the only geometric facts here, and they
//       exist because a mechanism can be topologically perfect and still wrong:
//       see `sprung_foot_not_lowest`.
//
//   facts.joints[]  #{ path, type, bodies[], resolved_bodies[], missing[] }
//       every `Physics*Joint`. `missing` = targets that are not bodies.
//
//   facts.filtered_pairs[]  #{ path, owner, targets[], target_owners[], missing[] }
//       every prim applying `PhysicsFilteredPairsAPI`. `owner` is the BODY the
//       prim's collider belongs to (itself, or its nearest ancestor body) and
//       `target_owners` the same for each target — because the pair avian filters
//       is between bodies, not between shapes. `missing` = targets that are not
//       prims on this stage.
//
//   facts.collision_groups[]  #{ path, merge, invert, includes[], filtered[],
//                                 missing_includes[], missing_filtered[] }
//       every `PhysicsCollisionGroup`. `includes` are collection:colliders roots
//       (a SUBTREE each), `filtered` the groups it does not collide with, and the
//       two `missing_*` lists the targets that resolve to nothing.
//
//   facts.prims[]   #{ path, type, parent, schemas[], attributes[],
//                      connected_attributes[], connections[], reals }
//       connections[] = #{ name, target_type, sources[] }
//       sources[] = #{ path, path_valid, prim_exists, property_exists,
//                      runtime_provider, runtime_provider_name, type }
//       every prim applying any schema or carrying a connection — the generic
//       projection, so connection diagnostics do not depend on a custom API
//       schema being applied to the sink. `reals` maps each authored real
//       scalar attribute to its value (`prim.reals["inputs:ratio"]`, `()` when
//       not authored), so a rule can compare parameters across wired prims.
//
//   facts.mass_inertia[]  #{ path, diagonal_inertia_authored,
//                            principal_axes_authored }
//       every `PhysicsMassAPI` prim that authors `physics:diagonalInertia` or
//       `physics:principalAxes`, with which side of the pair it authors.
//
//   facts.nested_gprims[]  #{ path, type, ancestor, ancestor_type }
//       every Boundable prim below a Gprim, with its nearest Gprim ancestor.
//       Covers prims with no schema, which `facts.prims` does not list.
//
//   facts.model_kinds[]  #{ path, kind, model_kind, in_model_hierarchy,
//                           parent, parent_kind, parent_group_kind }
//       every prim that authors `kind`. `model_kind` says the kind is a model
//       kind (component, group, assembly); `in_model_hierarchy` is USD's own
//       IsModel: every ancestor is a group kind. A root prim has parent "/",
//       which counts as a group.
//
//   facts.unregistered_properties[]  #{ path, name }
//       every authored `lunco:` property, on any prim, that no schema of the
//       stage's registry declares.
//
//   facts.runtime_connections[] #{ subject, source, source_prim,
//                                  source_property, direction, port_name,
//                                  provider, projected, port_exists, pending }
//       live-only evidence for runtime provider endpoints. File validation
//       supplies an empty array because it cannot observe ECS projection.
//
//   facts.runtime_connection_contracts[] #{ subject, error }
//       live connection rejection from the binding owner (units, frames, gains).
//
//   facts.runtime_port_collisions[] #{ subject, name, direction,
//                                      owners: [{source, direction, precedence}] }
//       live-only ownership evidence from the shared PortRegistry. This policy
//       owns whether the ambiguity is an error and how the repair is explained.
//
//   facts.runtime_joints[] #{ entity_bits, subject, linked, pending, native,
//                             graph, graph_available, detach_requested, effort_error }
//       live-only evidence for the one joint-detach lifecycle. `linked` is the
//       projected PhysicsJointLink contract; the other bits identify pending,
//       native, graph, and requested states. File validation supplies an empty
//       array because these are ECS facts, not authored USD opinions.
//
//   facts.control_bindings[] #{ prim, intent, port, valid }
//       composed control profiles projected from the canonical loader parser.
//
//   facts.vehicle_parts[]  #{ path, type, vehicle, body, purpose, collision_api,
//                              collision_state, wheel_projector, physical_wheel,
//                              rigid_body_api,
//                              render_excluded_by_proxy, visual_only,
//                              shape_valid, contract }
//       every renderable gprim below an assembly body. contract is the
//       composed result of the same collision/purpose/projector ownership the
//       runtime uses: collider, projector, visual-only, or a malformed
//       missing/unsupported contract.
//
//   facts.unsupported_program_prims[]  paths authored as unsupported `LunCoProgram`
//       concrete type. This narrow fact exists because an unregistered concrete
//       type has no applied schemas and therefore cannot appear in `facts.prims`.
//
//   facts.connector_programs[] #{ path, source_asset, connectors[] }
//       every program that declares an acausal `connectors:*` interface.
//
//   facts.collections[] #{ path, parent, name, error }
//       every standard collection of the composed stage. error is () or why its
//       membership cannot be computed.
//
//   facts.network_roots[] #{ path, parent, members[], synthesizer,
//                             modelica_member_count,
//                             units[], dangling_connectors[],
//                             invalid_program_sources[], invalid_causal_properties[],
//                             ambiguous_boundary_sources[], collection_error,
//                             synthesizer_error }
//       scopes applying CollectionAPI:components, including codeless-schema
//       runtimes whose applied-schema enumeration is incomplete.
//
//   facts.stage  #{ meters_per_unit_authored, meters_per_unit, fixed_hz,
//                   step_rate_error, physics_substeps, physics_substeps_error,
//                   substep_dt }
//       `meters_per_unit` is the composed length unit, () when the stage's
//       metrics are invalid.
//       the fixed-step contract the time owner selects from every
//       PhysicsScene's physxScene:timeStepsPerSecond, and the solver substeps
//       from lunco:physics:substeps (defaults when none is authored). Each
//       _error is () or why that selection fails.
//
//   facts.stand_in_lights[] #{ path, targets: [#{ path, exists, volume }] }
//       every light with `lunco:light:standsFor`. `volume` says that the target
//       is bound to a material with a shader on `outputs:volume`.
//
//   facts.volume_lights[] #{ path, volume, authored_inputs[] }
//   facts.draw_choices[] #{ path, merge, schema }
//       prims that author `lunco:draw:merge`.
//       every prim with `VolumeLightAPI`. `volume` as above, of the prim itself.
//       `authored_inputs` holds the names of its own `inputs:` that are authored.
//
//   facts.atmospheres[] #{ path, enabled, body_id, body_has_air }
//       every prim with `LunCoAtmosphereAPI`; `body_id` is () when not authored.
//
//   facts.flat_domes[] path
//       every `DomeLight` without a picture.
//
//   facts.site_gravity_anchors[] #{ path, body_id, body_valid, body_has_air }
//       explicit root site anchors; an omitted body ID uses the runtime Moon
//       default. facts.celestial_bodies[] #{ path, body_id, body_id_valid }
//       composed prims applying LunCoCelestialBodyAPI.
//
//   facts.drives[]  #{ path, joint_type, body0, body1, valid, realization,
//                      stiffness, damping, max_force }
//       semantic drive facts produced by the same typed USD→Avian reader as
//       runtime projection. `realization` is `force_based` or
//       `acceleration_based`; dimensional coefficients remain authoritative.
//
//   facts.armatures[]  #{ path, joint_type, armature, valid, error }
//       authored `physxJoint:armature` (kg m^2) judged by the runtime joint
//       reader; `error` names the violated contract when `valid` is false.
//
//   facts.gear_drives[]  #{ path, valid, realization, ratio, rest_offset,
//                           target_velocity, stiffness, damping, max_force }
//       semantic facts produced by the `lunco-usd-sim-authoring` gear reader. The
//       realization is the implicit force/acceleration solve installed by the
//       mobility owner; invalid authored values are retained so policy can
//       report them instead of allowing the runtime refusal to be discovered
//       only in logs.
//
//   facts.wheel_attachments[]  #{ path, valid, suspension, tire, index, visual_error }
//       standard PhysX wheel-attachment bindings resolved by the same topology
//       reader as runtime wheel admission. `valid = false` means no unique
//       direct/relationship-form binding exists.
//   facts.invalid_wheel_attachments[]  paths of malformed attachment prims or
//       wheels rejected by that canonical topology reader.
//
//   facts.shader_interfaces[] #{ subject, shader_path, declared_interface,
//                                 actual_interface, source_reflected,
//                                 source_valid, continuation_required,
//                                 expected_interface }
//       live WGSL reflection paired with the composed USD declaration. A
//       continuation-required entry belongs to a generated visual handoff;
//       measured DEM and collider geometry are outside this material contract.
//
//   facts.shader_prim_wires[] #{ shader, input, source, wesl, geometry[] }
//       connections on `inputs:*` of a Shader prim from outside its material
//       network. One material shares one value, so the projection reads such a
//       wire on the geometry that draws with the shader, never here.
//
//   facts.shader_stage_errors[] #{ geometry, shader_path, error }
//       drawn geometry whose WESL shader the renderer refuses for the terminal
//       that its material connects. File and Twin validation read the WESL file
//       for this; live lint supplies an empty array.
//
//   facts.shader_parameter_wires[] #{ geometry, input, source, shader,
//                                      shader_path, parameter, declared, scalar,
//                                      program }
//       connections on drawn geometry whose name is a parameter of the bound
//       WESL file, but not an input that the Shader prim declares. `declared`
//       says that the Shader prim has `parameter` and only the spelling on the
//       geometry differs. `program` says that the geometry is also a program,
//       which can have an input of that name. File and Twin validation read the
//       WESL file for this; live lint supplies an empty array.
//
// ── WHAT A RULE RETURNS ─────────────────────────────────────────────────────
//
//   #{ rule, severity, subject, message }
//
// `severity` is "error" | "warn" | "info". `subject` is the prim the author must
// open. `message` says what is wrong and then what to do — in that order, because
// the reader is deciding whether to act, not admiring the diagnosis.
//
// ── WHAT BELONGS HERE ───────────────────────────────────────────────────────
//
// A rule earns its place when the mistake is always wrong, has meaningful
// authoring repair, and is decidable from the authored stage or the explicit
// live-owner facts supplied to this policy. Anything that already fails loudly
// on its own does not: a linter that repeats the log is noise, and noise is how
// a real finding gets scrolled past.

/// One finding, built FIELD BY FIELD.
///
/// Not a map literal: rhai caps EXPRESSION complexity, and a four-field literal
/// nested inside two `for` loops trips "Expression exceeds maximum complexity" at
/// COMPILE time — which does not break one rule, it takes the whole policy down
/// and leaves the linter silently registering nothing. Every rule goes through
/// here so that failure mode cannot come back.
fn finding(rule, severity, subject, message) {
    let f = #{};
    f.rule = rule;
    f.severity = severity;
    f.subject = subject;
    f.message = message;
    f
}

/// The applied schemas of `path`, from the generic prim projection — the escape
/// hatch that lets a rule ask about a schema no fact was pre-chewed for.
fn schemas_of(path) {
    let prim = this.prim_at[path];
    if prim == () { [] } else { prim.schemas }
}

/// A collision-enabled prim without PhysicsCollisionAPI is ignored by the
/// USD-to-Avian compound reader. Terrain and PhysX wheel realizations are
/// excluded here because their dedicated owner rules provide the correct
/// realization-specific repair.
fn collision_enabled_without_api() {
    let out = [];
    for path in this.collision_enabled_without_api {
        out.push(finding(
            "collision-enabled-without-api",
            "error",
            path,
            "authors physics:collisionEnabled=true without PhysicsCollisionAPI; the USD-to-Avian reader ignores this prim. Apply PhysicsCollisionAPI for a solid shape or author false for visual-only geometry.",
        ));
    }
    out
}

/// A physical wheel is selected by a standard revolute joint targeting a
/// PhysxVehicleWheelAPI prim. That realization requires an authored rigid body
/// and enabled collision geometry; raycast wheels must not carry either. The
/// runtime has the same terminal contract, but this catches the error before
/// admission and prevents a generated shape or ignored schema from hiding it.
fn physical_wheel_collision_finding(part) {
    let detail = "";
    if !part.rigid_body_api { detail += "apply PhysicsRigidBodyAPI; "; }
    if !part.collision_api { detail += "apply PhysicsCollisionAPI; "; }
    if part.collision_state == "disabled" {
        detail += "set physics:collisionEnabled=true; ";
    }
    if part.collision_state == "malformed" {
        detail += "author physics:collisionEnabled as a boolean; ";
    }
    if !part.shape_valid && part.collision_api {
        detail += "author supported collision geometry; ";
    }
    if detail == "" { return (); }
    finding(
        "physical-wheel-collision-contract",
        "error",
        part.path,
        "physical wheel collision contract is incomplete: " + detail +
            "the runtime will refuse this physical wheel.",
    )
}

fn raycast_wheel_collision_finding(part) {
    if part.contract == "raycast-rigid-body" {
        return finding(
            "raycast-wheel-collision-contract",
            "error",
            part.path,
            "raycast wheel applies PhysicsRigidBodyAPI; remove the body schema because raycast wheels are query-only.",
        );
    }
    if part.contract == "raycast-collider" {
        return finding(
            "raycast-wheel-collision-contract",
            "error",
            part.path,
            "raycast wheel has enabled or malformed collision authoring; disable or remove its collider because raycast wheels are query-only.",
        );
    }
    ()
}

fn wheel_realization_collision_contract() {
    let out = [];
    for part in this.vehicle_parts {
        if !part.wheel_projector { continue; }
        let f = if part.physical_wheel {
            physical_wheel_collision_finding(part)
        } else {
            raycast_wheel_collision_finding(part)
        };
        if f != () { out.push(f); }
    }
    out
}

/// USD permits mesh wheel colliders. Their discrete collision envelope can
/// disturb rolling contact; this is a model-fidelity warning, not a rejection.
fn mesh_wheel_rolling_contact() {
    let out = [];
    for part in this.vehicle_parts {
        if part.type != "Mesh" || !part.collision_api
            || part.collision_state != "enabled" || part.visual_only {
            continue;
        }
        if !this.schemas_of(part.body).contains("PhysxVehicleWheelAPI") {
            continue;
        }
        out.push(finding("wheel-mesh-rolling-contact", "warn", part.path,
            "Mesh wheel collision is supported, but its collision approximation may produce faceted or non-circular rolling contact and unstable tire loads. Prefer an analytic Cylinder with the authored axle axis, or a raycast wheel. Keep detailed tread meshes visual-only; validate rolling, slip and penetration when retaining mesh collision."));
    }
    out
}

/// Every non-wheel renderable gprim below a vehicle assembly must have one
/// collision owner. Purpose/disabled metadata are explicit alternatives; an
/// unannotated visual shape is a silently dropped part. Wheel realizations have
/// their own stricter contract above.
fn vehicle_part_collision_contract() {
    let out = [];
    for part in this.vehicle_parts {
        if part.physical_wheel { continue; }
        if part.contract == "collider"
            || part.contract == "projector"
            || part.contract == "physical-collider"
            || part.contract == "visual-only" {
            continue;
        }
        let message = "vehicle part has no usable collision owner: ";
        if part.contract == "missing-collider-api" {
            message += "apply PhysicsCollisionAPI for a solid representative, or author physics:collisionEnabled=false or purpose=guide for intentional visual-only geometry.";
        } else if part.contract == "unsupported-collider" {
            message += "its PhysicsCollisionAPI geometry cannot be built by the USD-to-Avian reader; author a supported collider representative.";
        } else {
            message += "physics:collisionEnabled is malformed; author a boolean value.";
        }
        out.push(finding(
            "vehicle-part-collision-contract",
            "error",
            part.path,
            message,
        ));
    }
    out
}

/// Whether a component collection uses the standard generated Modelica owner.
/// The fact producer resolves omitted selectors to the canonical owner name.
fn is_modelica_network(scope) {
    scope.synthesizer == "acausal-network"
}

/// Rust projects control bindings with the canonical loader parser. The
/// authored policy owns severity and wording, so this contract can evolve
/// without rebuilding the scene-validation crate. No duplicated spelling list
/// lives here: `valid` is evidence from the single runtime authority.
fn control_binding_contract() {
    let out = [];
    if this.control_bindings == () { return out; }
    for binding in this.control_bindings {
        if binding.valid { continue; }
        let message = "names `" + binding.intent + "`, which is not a control intent; "
            + "the loader skips it, so this binding never actuates anything";
        out.push(finding(
            "control-binding-unknown-intent",
            "error",
            binding.prim,
            message,
        ));
    }
    out
}

// A continuation is admitted only after its declared and reflected interfaces match.
const LUNAR_SURFACE_CONTINUATION_INTERFACE = "lunco.lunar-surface-continuation.v1";

fn lunar_surface_continuation_action(facts) {
    if !facts.source_reflected { return #{ action: "wait" }; }
    let compatible = facts.source_valid
        && facts.declared_interface == facts.expected_interface
        && facts.actual_interface == facts.expected_interface
        && facts.expected_interface == LUNAR_SURFACE_CONTINUATION_INTERFACE;
    if compatible { return #{ action: "compose" }; }
    #{ action: "hold" }
}

fn shader_interface_contract() {
    let out = [];
    if this.shader_interfaces == () { return out; }
    for shader in this.shader_interfaces {
        if !shader.source_reflected { continue; }
        let declares_contract = shader.declared_interface != ""
            || shader.continuation_required;
        let failed = declares_contract && !shader.source_valid;
        let mismatch = shader.declared_interface != ""
            && shader.declared_interface != shader.actual_interface;
        let missing_required = shader.continuation_required
            && (shader.declared_interface != shader.expected_interface
                || shader.actual_interface != shader.expected_interface);
        if failed || mismatch || missing_required {
            let message = "USD declares interface `" + shader.declared_interface
                + "`, WGSL reflects `" + shader.actual_interface + "`; ";
            let repair = "make the USD interface declaration match the selected WGSL source.";
            if shader.continuation_required {
                repair = "author the USD-selected body Shader with `info:wesl:interface` equal to `";
                repair += shader.expected_interface;
                repair += "` and use a valid WGSL source that declares the same interface.";
            }
            out.push(finding(
                "usd-shader-interface-contract",
                "error",
                shader.subject,
                message + repair,
            ));
        }
    }
    out
}

/// The renderer refuses a shader that does not fit the terminal of its material, such
/// as a volume that draws its own final colour. Its reason names the remedy.
fn shader_stage_refused() {
    let out = [];
    if this.shader_stage_errors == () { return out; }
    for shader in this.shader_stage_errors {
        out.push(finding("shader-stage-refused", "error", shader.geometry,
            shader.shader_path + " cannot draw this geometry: " + shader.error));
    }
    out
}

/// A wire on a Shader prim is valid USD, but nothing reads it.
fn shader_prim_wire_unread() {
    let out = [];
    if this.shader_prim_wires == () { return out; }
    for wire in this.shader_prim_wires {
        let name = "`inputs:" + wire.input + "`";
        let m = "nothing reads the connection of " + name + " to <" + wire.source + "> — ";
        if !wire.wesl {
            m += "only a Shader with a WESL source has values that a connection can drive.";
        } else {
            m += "keep a constant " + name + " here as the resting value, and author the connection on ";
            if wire.geometry.is_empty() {
                m += "the geometry that binds this material; no geometry of this stage does.";
            } else {
                m += "the geometry that draws with it: ";
                let first = true;
                for path in wire.geometry {
                    if !first { m += ", "; }
                    first = false;
                    m += path;
                }
                m += ".";
            }
        }
        out.push(finding("shader-prim-wire-unread", "error", wire.shader, m));
    }
    out
}

/// A wire on geometry that names a parameter of the WESL file reaches it only
/// when the Shader prim declares that parameter.
fn shader_parameter_wire_undeclared() {
    let out = [];
    if this.shader_parameter_wires == () { return out; }
    for wire in this.shader_parameter_wires {
        if wire.program { continue; }
        let m = "the connection of `inputs:" + wire.input + "` does not reach the shader value `";
        m += wire.parameter + "` of " + wire.shader_path + " — ";
        if !wire.scalar {
            m += "a connection can drive only an `f32` value.";
        } else if wire.declared {
            m += "name it `inputs:" + wire.parameter + "` here.";
        } else {
            m += "declare `float inputs:" + wire.parameter + "` with its resting value on "
                + wire.shader + ".";
            if wire.input != wire.parameter {
                m += " Name the connected input `inputs:" + wire.parameter + "` here.";
            }
        }
        out.push(finding("shader-parameter-wire-undeclared", "error", wire.geometry, m));
    }
    out
}

/// Every rule is a method of the facts, `facts.rule()`: Rhai copies an argument
/// of a script function and passes `this` by reference, and the facts of a large
/// scene are too big to copy for each rule, let alone for each prim.
fn lint_usd(facts) {
    // The prims by path, for the rules that look one up.
    let prim_at = #{};
    for prim in facts.prims { prim_at[prim.path] = prim; }
    facts.prim_at = prim_at;
    let out = [];
    for f in facts.shader_interface_contract() { out.push(f); }
    for f in facts.shader_prim_wire_unread() { out.push(f); }
    for f in facts.shader_parameter_wire_undeclared() { out.push(f); }
    for f in facts.shader_stage_refused() { out.push(f); }
    for f in facts.control_binding_contract() { out.push(f); }
    for f in facts.stage_meters_per_unit_missing() { out.push(f); }
    for f in facts.epoch_api_requires_authored_time() { out.push(f); }
    for f in facts.physics_scene_step_rate_invalid() { out.push(f); }
    for f in facts.physics_scene_substeps_invalid() { out.push(f); }
    for f in facts.site_anchor_gravity_source() { out.push(f); }
    for f in facts.sight_line_contract() { out.push(f); }
    for f in facts.stand_in_light_contract() { out.push(f); }
    for f in facts.volume_light_contract() { out.push(f); }
    for f in facts.draw_choice_contract() { out.push(f); }
    for f in facts.atmosphere_contract() { out.push(f); }
    for f in facts.direction_consumer_contract() { out.push(f); }
    for f in facts.connection_contract() { out.push(f); }
    for f in facts.runtime_connection_contract() { out.push(f); }
    for f in facts.runtime_connection_engineering_contract() { out.push(f); }
    for f in facts.runtime_port_owner_contract() { out.push(f); }
    for f in facts.runtime_joint_contract() { out.push(f); }
    for f in facts.collision_enabled_without_api() { out.push(f); }
    for f in facts.wheel_realization_collision_contract() { out.push(f); }
    for f in facts.mesh_wheel_rolling_contact() { out.push(f); }
    for f in facts.vehicle_part_collision_contract() { out.push(f); }
    for f in facts.unsupported_program_prim_type() { out.push(f); }
    for f in facts.connector_requires_modelica() { out.push(f); }
    for f in facts.connector_requires_network_root() { out.push(f); }
    for f in facts.nested_body_no_joint() { out.push(f); }
    for f in facts.mass_without_collider() { out.push(f); }
    for f in facts.mass_contribution_with_collider() { out.push(f); }
    for f in facts.nested_link_node() { out.push(f); }
    for f in facts.joint_target_not_a_body() { out.push(f); }
    for j in facts.joints {
        if j.resolved_bodies.len()==2 && j.resolved_bodies[0]==j.resolved_bodies[1] {
            out.push(finding("joint-same-body", "error", j.path,
                "Both joint endpoints resolve to the same rigid body; a constraint requires distinct bodies."));
        }
    }
    for f in facts.dynamic_body_no_collider() { out.push(f); }
    for f in facts.mass_outside_any_body() { out.push(f); }
    for f in facts.inertia_principal_axes_unpaired() { out.push(f); }
    for f in facts.shape_under_shape() { out.push(f); }
    for f in facts.kind_outside_model_hierarchy() { out.push(f); }
    for f in facts.lunco_property_undeclared() { out.push(f); }
    for f in facts.axle_inertia_too_small() { out.push(f); }
    for f in facts.invalid_joint_drive_coefficients() { out.push(f); }
    for f in facts.invalid_joint_armature() { out.push(f); }
    for f in facts.invalid_gear_drive() { out.push(f); }
    for f in facts.invalid_wheel_attachment_topology() { out.push(f); }
    for f in facts.sprung_foot_not_lowest() { out.push(f); }
    for f in facts.body_is_its_own_scaled_mesh() { out.push(f); }
    for f in facts.filtered_pair_is_inert() { out.push(f); }
    for f in facts.collision_group_is_inert() { out.push(f); }
    for f in facts.empty_component_network() { out.push(f); }
    for f in facts.invalid_collection() { out.push(f); }
    for f in facts.invalid_component_collection() { out.push(f); }
    for f in facts.invalid_network_synthesizer() { out.push(f); }
    for f in facts.telemetry_target_contract() { out.push(f); }
    for f in facts.dangling_network_connector() { out.push(f); }
    for f in facts.invalid_network_program_source() { out.push(f); }
    for f in facts.invalid_modelica_causal_cardinality() { out.push(f); }
    for f in facts.ambiguous_modelica_boundary() { out.push(f); }
    out
}

/// A USD connection is only useful when its source property survives composed
/// resolution and its value type agrees with the consuming attribute. The
/// fact producer does the authored/composed stage work; runtime-only providers
/// are checked again against the live PortRegistry by RunLint. This policy
/// keeps the finding actionable and points at the consuming property so an
/// editor can focus it.
fn connection_contract() {
    let out = [];
    for prim in this.prims {
        for issue in connection_prim_contract(prim) { out.push(issue); }
    }
    out
}

fn connection_prim_contract(prim) {
    let out = [];
    for connection in prim.connections {
        let subject = prim.path + "." + connection.name;
        for source in connection.sources {
            let issue = connection_source_issue(subject, connection.target_type, source);
            if issue != () { out.push(issue); }
        }
    }
    out
}

fn connection_source_issue(subject, target_type, source) {
    if !source.path_valid { return connection_source_path_invalid(subject, source.path); }
    if !source.prim_exists { return connection_source_prim_missing(subject, source.path); }
    if !source.property_exists && !source.runtime_provider {
        return connection_source_property_missing(subject, source.path);
    }
    if target_type != "" && source.type != "" && !source.types_agree {
        return connection_source_type_mismatch(subject, source.path, source.type, target_type);
    }
    ()
}

fn connection_source_path_invalid(subject, source_path) {
    let message = "connects to <";
    message += source_path;
    message += ">, which is not a valid USD property path. Author a source prim property such as /Controller.outputs:throttle.";
    finding("connection-source-path-invalid", "error", subject, message)
}

fn connection_source_prim_missing(subject, source_path) {
    let message = "connects to <";
    message += source_path;
    message += ">, but its source prim is absent from the composed stage. Fix the source path or add the referenced component before running the model.";
    finding("connection-source-prim-missing", "error", subject, message)
}

fn connection_source_property_missing(subject, source_path) {
    let message = "connects to <";
    message += source_path;
    message += ">, but that source property is not declared on the composed prim. Author the output/connector property or correct the connection path.";
    finding("connection-source-property-missing", "error", subject, message)
}

fn connection_source_type_mismatch(subject, source_path, source_type, target_type) {
    let message = "connects <";
    message += source_path;
    message += " (";
    message += source_type;
    message += ") to a ";
    message += target_type;
    message += " sink. Author USD attribute types that agree on both ends.";
    finding("connection-source-type-mismatch", "error", subject, message)
}

/// A runtime provider may expose a port only after projection. The fact
/// producer checks the exact live direction/name; this policy decides whether
/// the result is a warning while projection settles or an actionable error.
fn runtime_connection_contract() {
    let out = [];
    for connection in this.runtime_connections {
        if connection.direction == "" {
            let message = "connects to <";
            message += connection.source;
            message += ">, but the runtime source property has no inputs:/outputs: namespace. Author the exact runtime port path.";
            out.push(finding(
                "connection-source-runtime-direction-invalid",
                "error",
                connection.subject,
                message,
            ));
            continue;
        }
        if connection.port_exists { continue; }
        if !connection.projected || connection.pending {
            let message = "connects to <";
            message += connection.source;
            message += "> on ";
            message += connection.provider;
            message += ", but its projected ";
            message += connection.direction;
            message += " port ";
            message += connection.port_name;
            message += " is not published yet. Wait for projection and run lint again.";
            out.push(finding(
                "connection-source-runtime-port-pending",
                "warn",
                connection.subject,
                message,
            ));
        } else {
            let message = "connects to <";
            message += connection.source;
            message += "> on ";
            message += connection.provider;
            message += ", but the projected ";
            message += connection.direction;
            message += " port ";
            message += connection.port_name;
            message += " is unavailable. Fix the runtime port name/direction or attach the provider before running the model.";
            out.push(finding(
                "connection-source-runtime-port-missing",
                "error",
                connection.subject,
                message,
            ));
        }
    }
    out
}

/// Binding owns engineering compatibility; lint explains the same rejection.
fn runtime_connection_engineering_contract() {
    let out = [];
    if this.runtime_connection_contracts == () { return out; }
    for connection in this.runtime_connection_contracts {
        out.push(finding("connection-engineering-contract-invalid", "error", connection.subject,
            connection.error + "; correct the endpoint units/frames or author an explicit transform."));
    }
    out
}

/// Duplicate public names are ambiguous on the access side that has multiple
/// owners. The repair is to author distinct names at the owning boundary.
fn port_owner_namespace(direction) {
    if direction == "in" { return "inputs"; }
    if direction == "out" { return "outputs"; }
    "inputs/outputs"
}

fn port_owner_line(subject, name, owner) {
    let source = if owner.source == "" { "unknown backend" } else { owner.source };
    source + " at " + subject + "." + port_owner_namespace(owner.direction)
        + ":" + name + " (registry precedence " + owner.precedence.to_string() + ")"
}

fn port_owner_lines(collision) {
    let lines = [];
    for owner in collision.owners {
        lines.push(port_owner_line(collision.subject, collision.name, owner));
    }
    lines
}

fn port_collision_access(direction) {
    if direction == "input" { return "writes may be routed to the winner"; }
    if direction == "output" { return "reads may be routed to the winner"; }
    "reads and writes may be routed to the winner"
}

fn port_collision_message(collision, owner_lines) {
    let message = "PORT_OWNER_COLLISION: `" + collision.name + "` has "
        + collision.owners.len().to_string() + " " + collision.direction
        + " owners on " + collision.subject + "\n  winner: " + owner_lines[0];
    for i in 1..owner_lines.len() {
        message += "\n  shadowed: " + owner_lines[i];
    }
    message + "\n  " + port_collision_access(collision.direction)
        + "; give the owners distinct public port names"
}

fn runtime_port_owner_contract() {
    let out = [];
    if this.runtime_port_collisions == () { return out; }
    for collision in this.runtime_port_collisions {
        let owner_lines = port_owner_lines(collision);
        let message = port_collision_message(collision, owner_lines);
        out.push(finding("port-owner-collision", "error", collision.subject, message));
    }
    out
}

/// A live joint-shaped entity must have the bridge's endpoint link and an
/// installed graph resource. This is an ECS projection check, so it is only
/// populated by `RunLint` on a loaded stage; file validation leaves the array
/// empty. The command path rejects the same malformed state before it can
/// bypass solver-owned retirement.
fn runtime_joint_state_present(joint) {
    joint.pending || joint.native || joint.graph || joint.detach_requested
}

fn runtime_joint_contract() {
    let out = [];
    if this.runtime_joints == () { return out; }
    for joint in this.runtime_joints {
        if joint.effort_error != () {
            out.push(finding("joint-effort-contract-invalid", "error", joint.subject,
                joint.effort_error + "; use one external torque/motion boundary and disable the native motor."));
        }
        if !joint.graph_available {
            out.push(finding(
                "runtime-joint-graph-unavailable",
                "error",
                joint.subject,
                "the live joint has no Avian JointGraph resource; physics admission/detachment is not installed — add the physics bridge before running the scene",
            ));
            continue;
        }
        if runtime_joint_state_present(joint) && !joint.linked {
            out.push(finding(
                "runtime-joint-link-missing",
                "error",
                joint.subject,
                "the live joint carries solver state without PhysicsJointLink; repair authored/projection topology before detaching or integrating",
            ));
            continue;
        }
        if joint.linked && !runtime_joint_state_present(joint) {
            out.push(finding(
                "runtime-joint-not-admitted",
                "warn",
                joint.subject,
                "PhysicsJointLink is present but the joint has not reached pending/native/graph admission; inspect projection readiness before treating it as attached",
            ));
        }
    }
    out
}

/// A telemetry declaration either lives on the prim that exposes its sampled
/// port or names exactly one measured prim through the standard relationship.
/// A Scope with no runtime surface is never allowed to self-bind: that would
/// create a channel which is visible in metadata but has no producer.
fn telemetry_target_contract() {
    let out = [];
    for declaration in this.telemetry_declarations {
        let path = declaration.path;
        if !declaration.source_valid {
            out.push(telemetry_source_missing_finding(path));
        }
        let issue_kind = telemetry_target_issue_kind(declaration);
        if issue_kind == 1 {
            out.push(telemetry_target_cardinality_finding(path));
        }
        if issue_kind == 2 {
            out.push(telemetry_target_required_finding(path));
        }
        if issue_kind == 3 {
            out.push(telemetry_target_missing_finding(path));
        }
    }
    out
}

fn telemetry_target_issue_kind(declaration) {
    if declaration.targets.len() > 1 {
        return 1;
    }
    if telemetry_target_required(declaration) {
        return 2;
    }
    if telemetry_target_missing(declaration) {
        return 3;
    }
    0
}

fn telemetry_target_required(declaration) {
    declaration.targets.len() == 0 && !declaration.direct_surface
}

fn telemetry_target_missing(declaration) {
    declaration.targets.len() == 1 && !declaration.target_exists
}

fn telemetry_source_missing_finding(path) {
    finding(
        "telemetry-source-missing",
        "error",
        path,
        "Telemetry declaration has no non-empty lunco:telemetry:port or lunco:telemetry:reflect; author one source field.",
    )
}

fn telemetry_target_cardinality_finding(path) {
    finding(
        "telemetry-target-cardinality",
        "error",
        path,
        "Telemetry declaration has multiple lunco:telemetry:target relationships; author exactly one target.",
    )
}

fn telemetry_target_required_finding(path) {
    finding(
        "telemetry-target-required",
        "error",
        path,
        "Telemetry declaration has no target relationship and its prim exposes no sampled port; place it on the measured prim or author exactly one lunco:telemetry:target.",
    )
}

fn telemetry_target_missing_finding(path) {
    finding(
        "telemetry-target-missing",
        "error",
        path,
        "Telemetry target relationship resolves to no composed prim; author a target that exists on the composed stage.",
    )
}

/// The native motor owner integrates dimensional force and acceleration laws
/// implicitly. Rhai reports invalid authored coefficients from composed facts.
fn invalid_joint_drive_coefficients() {
    let out=[];
    for drive in this.drives {
        if !drive.valid && !(drive.stiffness<0.0 || drive.damping<0.0) {
            out.push(finding("joint-drive-invalid-parameters","error",drive.path,
                "Drive targets and gains must be finite; the force limit must be non-negative, with positive infinity denoting no limit."));
        }
        if drive.stiffness<0.0 {
            out.push(finding("joint-drive-negative-stiffness","error",drive.path,
                "Negative stiffness injects energy; author finite stiffness >= 0."));
        }
        if drive.damping<0.0 {
            out.push(finding("joint-drive-negative-damping","error",drive.path,
                "Negative damping injects energy; author finite damping >= 0."));
        }
    }
    out
}

/// The revolute solve installs an armature only when it is finite and
/// non-negative on a hinge; the runtime rejects the joint otherwise.
fn invalid_joint_armature() {
    let out=[];
    for armature in this.armatures {
        if armature.valid { continue; }
        out.push(finding("joint-armature-invalid","error",armature.path,
            armature.error + ". Author physxJoint:armature as a finite rotor inertia >= 0 on a PhysicsRevoluteJoint."));
    }
    out
}

/// The custom gear projection has one canonical reader. A malformed ratio,
/// drive value or drive type means the runtime refuses to install the coupling;
/// report that authoring error before a run. Positive coefficients are not
/// rejected here because the mobility owner resolves them implicitly per
/// substep, so there is no asset-specific stiffness limit to guess in policy.
fn invalid_gear_drive() {
    let out = [];
    for drive in this.gear_drives {
        if drive.valid { continue; }
        let m = "has a malformed PhysxPhysicsGearJoint angular drive or ratio — the canonical USD-sim reader refuses to install this coupling. Author a finite non-zero gearRatio, finite non-negative stiffness/damping/maxForce, and drive:angular:physics:type = force or acceleration.";
        out.push(finding("invalid-gear-drive", "error", drive.path, m));
    }
    out
}

/// The standard wheel attachment is the one identity that connects a wheel to
/// its tire, suspension and vehicle index. Runtime admission rejects an absent
/// or ambiguous binding; report the same canonical result before simulation.
fn invalid_wheel_attachment_topology() {
    let out = [];
    for wheel in this.wheel_attachments {
        if wheel.visual_error != () {
            out.push(finding("wheel-visual-contract", "error", wheel.path, wheel.visual_error));
        }
        if wheel.valid { continue; }
        let m = "has no unique PhysxVehicleWheelAttachmentAPI binding — the runtime refuses to spawn this wheel. Author exactly one direct or relationship-form attachment with a wheel, suspension, tire and non-negative index.";
        out.push(finding("invalid-wheel-attachment-topology", "error", wheel.path, m));
    }
    for path in this.invalid_wheel_attachments {
        let m = "is an invalid PhysxVehicleWheelAttachmentAPI topology — the canonical runtime resolver refused this attachment instead of selecting a first or last target. Author one singular wheel, suspension, tire and index relationship.";
        out.push(finding("invalid-wheel-attachment-topology", "error", path, m));
    }
    out
}

/// A link endpoint must be the single physical phase centre of its assembly.
/// A nested endpoint is always a duplicate declaration and would create a
/// spurious short link between the parent and child nodes.
fn nested_link_node() {
    let out = [];
    for prim in this.prims {
        if !is_link_prim(prim) { continue; }
        if this.has_link_parent(prim.parent) {
            let issue = nested_link_finding(prim.path);
            out.push(issue);
        }
    }
    out
}

fn is_link_prim(prim) {
    prim.schemas.contains("LunCoLinkAPI")
}

fn has_link_parent(path) {
    this.schemas_of(path).contains("LunCoLinkAPI")
}

fn nested_link_finding(path) {
    finding(
        "nested-link-node",
        "error",
        path,
        "Link endpoint is nested below another link endpoint; keep only the physical phase-centre endpoint (usually the aperture) to prevent a self-link.",
    )
}

/// OpenUSD permits an omitted `metersPerUnit` and defines its fallback as
/// centimetres (0.01 m/unit). LunCo assets are authored in explicit metres, so
/// omission is a warning: it is valid USD but an easy way to import a scene at
/// 1/100 scale when the author meant metres.
fn stage_meters_per_unit_missing() {
    let out = [];
    if !this.stage.meters_per_unit_authored {
        out.push(finding(
            "stage-meters-per-unit-missing",
            "warn",
            "<stage>",
            "Stage omits metersPerUnit; OpenUSD defaults to 0.01 m/unit (centimetres). Author metersPerUnit = 1 for a LunCo metre-stage asset.",
        ));
    }
    out
}

/// One scene has one simulation clock. An unreadable, out-of-range, or
/// disagreeing physxScene:timeStepsPerSecond faults the scene at load with
/// `simulation-rate-invalid`; lint names the authored cause first.
fn physics_scene_step_rate_invalid() {
    let out = [];
    if this.stage.step_rate_error != () {
        out.push(finding(
            "physics-scene-step-rate-invalid",
            "error",
            "<stage>",
            this.stage.step_rate_error + ". Author one integer physxScene:timeStepsPerSecond on the PhysicsScene, or omit it for the default rate.",
        ));
    }
    out
}

/// One scene has one solver. An unreadable, out-of-range, or disagreeing
/// lunco:physics:substeps is not applied, and the scene keeps its earlier count.
fn physics_scene_substeps_invalid() {
    let out = [];
    if this.stage.physics_substeps_error != () {
        out.push(finding(
            "physics-scene-substeps-invalid",
            "error",
            "<stage>",
            this.stage.physics_substeps_error + ". Author one integer lunco:physics:substeps from 1 to 64 on the PhysicsScene, or omit it for the standard 8.",
        ));
    }
    out
}

/// `LunCoEpochAPI` opts the scene into a repeatable authored epoch. A scene with
/// celestial sources but no valid root epoch uses current computer time; lint
/// warns because that date changes between launches.
fn epoch_api_requires_authored_time() {
    let out = [];
    let root_path = if this.stage.default_prim == () {
        "<stage>"
    } else {
        "/" + this.stage.default_prim
    };
    let root_has_epoch_api = false;
    let has_celestial_source = false;
    for prim in this.prims {
        if prim.path == root_path && prim.schemas.contains("LunCoEpochAPI") {
            root_has_epoch_api = true;
        }
        if prim.schemas.contains("LunCoCelestialBodyAPI") {
            has_celestial_source = true;
        }
        if !prim.schemas.contains("LunCoEpochAPI") {
            continue;
        }
        if prim.path != root_path {
            out.push(finding(
                "epoch-api-missing-time",
                "warn",
                prim.path,
                "LunCoEpochAPI is only read from the selected scene root. Move it and lunco:time:epochJd to the root; runtime uses current computer UTC converted to TDB until then.",
            ));
            continue;
        }
        if prim.epoch_jd != () && prim.epoch_jd.is_finite() && prim.epoch_jd != 0.0 {
            continue;
        }
        out.push(finding(
            "epoch-api-missing-time",
            "warn",
            prim.path,
            "LunCoEpochAPI has no valid non-zero root lunco:time:epochJd. Runtime uses current computer UTC converted to TDB; author an epoch for repeatable celestial time.",
        ));
    }
    if has_celestial_source && !root_has_epoch_api {
        out.push(finding(
            "epoch-api-missing-time",
            "warn",
            root_path,
            "The composed stage contains LunCoCelestialBodyAPI but has no valid authored scene epoch. Runtime uses current computer UTC converted to TDB; author LunCoEpochAPI and a non-zero lunco:time:epochJd for repeatability.",
        ));
    }
    out
}

/// A SiteAnchor selects body-surface gravity. Its body ID must resolve to a
/// composed celestial declaration; the anchor does not compose that provider.
fn site_anchor_gravity_source() {
    let out = [];
    let needs_surface_gravity = false;
    for body in this.bodies {
        if body.simulated && !body.kinematic {
            needs_surface_gravity = true;
            break;
        }
    }
    if !needs_surface_gravity { return out; }

    for anchor in this.site_gravity_anchors {
        if !anchor.body_valid {
            out.push(finding(
                "site-anchor-body-invalid",
                "error",
                anchor.path,
                "SiteAnchor needs a valid non-zero integer `lunco:anchor:body`. Author a supported body identity; a missing body field defaults to Moon (301).",
            ));
            continue;
        }
        let resolved = false;
        for body in this.celestial_bodies {
            if body.body_id_valid && body.body_id == anchor.body_id {
                resolved = true;
                break;
            }
        }
        if resolved { continue; }
        let message = "SiteAnchor body ID " + anchor.body_id.to_string()
            + " has no matching composed `LunCoCelestialBodyAPI` declaration. `SiteAnchor` selects body-surface gravity but does not load its body/provider; compose a celestial system containing this ID, or remove the anchor and use flat `UsdPhysicsScene` gravity.";
        out.push(finding(
            "site-anchor-celestial-body-missing",
            "error",
            anchor.path,
            message,
        ));
    }
    out
}

/// A `LunCoSightLine` measures one target from its parent environment probe.
/// The probe supplies origin, mount frame, sampling points and optical proxies,
/// so the parent must apply `LunCoEnvironmentProbeAPI`. The target is exactly
/// one prim named by `lunco:sight:target`. A spawnable asset cannot reach scene
/// prims across its reference boundary, so it may leave the relationship for
/// the composing scene to bind with an `over`.
fn sight_line_contract() {
    let out = [];
    for prim in this.prims {
        if prim.type != "LunCoSightLine" { continue; }
        for issue in this.sight_line_findings(prim) { out.push(issue); }
    }
    out
}

fn sight_line_findings(prim) {
    let out = [];
    if !this.sight_prim_has_schema(prim.parent, "LunCoEnvironmentProbeAPI") {
        out.push(sight_parent_not_probe(prim));
    }
    let issue = this.sight_target_finding(prim);
    if issue != () { out.push(issue); }
    out
}

fn sight_parent_not_probe(prim) {
    finding(
        "sight-line-parent-not-probe", "error", prim.path,
        "A LunCoSightLine must be a child of a prim that applies LunCoEnvironmentProbeAPI; the probe is its origin and mount frame.",
    )
}

fn sight_target_finding(prim) {
    let targets = prim.sight_targets;
    let count = targets.len();
    if count > 1 { return sight_target_ambiguous(prim, count); }
    if count == 0 {
        if this.stage.root_spawnable == true { return (); }
        return sight_target_unbound(prim);
    }
    if targets[0].exists { return (); }
    sight_target_missing(prim, targets[0].path)
}

fn sight_target_ambiguous(prim, count) {
    let message = "`lunco:sight:target` names " + count;
    message += " prims; a sight line measures exactly one target.";
    finding("sight-line-target-ambiguous", "error", prim.path, message)
}

fn sight_target_unbound(prim) {
    finding(
        "sight-line-target-unbound", "error", prim.path,
        "`lunco:sight:target` is empty. Bind the target in this scene, for example with an `over` that sets `rel lunco:sight:target = </Path/To/Target>`.",
    )
}

fn sight_target_missing(prim, target) {
    let message = "`lunco:sight:target` names `" + target;
    message += "`, which is not a prim in this stage.";
    finding("sight-line-target-missing", "error", prim.path, message)
}

/// A lamp with `lunco:light:standsFor` replaces the light of one volume where a
/// renderer does not light surfaces with the volume itself. A target that is no
/// volume is never traced, so the relationship would have no effect.
fn stand_in_light_contract() {
    let out = [];
    for light in this.stand_in_lights {
        let count = light.targets.len();
        if count > 1 {
            out.push(finding("light-stands-for-ambiguous", "error", light.path,
                "`lunco:light:standsFor` names " + count + " prims; a lamp stands for exactly one volume."));
            continue;
        }
        let target = light.targets[0];
        if !target.exists {
            out.push(finding("light-stands-for-missing", "error", light.path,
                "`lunco:light:standsFor` names `" + target.path + "`, which is not a prim in this stage."));
        } else if !target.volume {
            out.push(finding("light-stands-for-not-a-volume", "error", light.path,
                "`lunco:light:standsFor` names `" + target.path + "`, whose material has no shader on outputs:volume. Name the volume that emits this light, or remove the relationship."));
        }
    }
    out
}

// The light inputs that `VolumeLightAPI` brings with it. The emission of the
// material is the whole light, so a value here would have no effect.
const VOLUME_LIGHT_INPUTS = ["inputs:intensity", "inputs:exposure", "inputs:color",
    "inputs:normalize", "inputs:enableColorTemperature", "inputs:colorTemperature",
    "inputs:diffuse", "inputs:specular"];

/// `VolumeLightAPI` says that a volume is a light. Its material gives the light.
fn volume_light_contract() {
    let out = [];
    for light in this.volume_lights {
        if !light.volume {
            out.push(finding("volume-light-not-a-volume", "error", light.path,
                "`VolumeLightAPI` is applied to a prim whose material has no shader on outputs:volume, so there is no light. Bind a volume material, or remove the schema."));
        }
        for name in light.authored_inputs {
            if !(name in VOLUME_LIGHT_INPUTS) { continue; }
            out.push(finding("volume-light-input-unread", "warn", light.path,
                "a volume light authors `" + name + "`, which no renderer reads: the emission of its material is the light. Set the emission there."));
        }
    }
    out
}

fn draw_choice_contract() {
    let out = [];
    for choice in this.draw_choices {
        if !(choice.merge in ["auto", "never", "together"]) {
            out.push(finding("draw-merge-unknown", "error", choice.path,
                "`lunco:draw:merge` must be the token auto, never or together, not `" + choice.merge + "`."));
        }
        if !choice.schema {
            out.push(finding("draw-merge-without-schema", "warn", choice.path,
                "`lunco:draw:merge` is authored without its schema: prepend apiSchemas = [LunCoDrawAPI]."));
        }
    }
    out
}

/// The air belongs to the body that the scene lies on, or to the one that a flat
/// scene names; `LunCoAtmosphereAPI` on the root states what is different there. The
/// sky lights a scene with air, so a flat light over it counts the same light twice.
fn atmosphere_contract() {
    let out = [];
    let root = if this.stage.default_prim == () { "" } else { "/" + this.stage.default_prim };
    let site = if this.site_gravity_anchors.len() == 0 { () } else { this.site_gravity_anchors[0] };
    let has_air = site != () && site.body_has_air;
    for air in this.atmospheres {
        if air.path != root {
            out.push(finding("air-not-on-root", "error", air.path,
                "`LunCoAtmosphereAPI` is applied to a prim that is not the root of the scene, so nothing reads it. Apply it to the root prim."));
            continue;
        }
        if !air.enabled { has_air = false; continue; }
        if site != () && air.body_id != () {
            out.push(finding("air-body-twice", "error", air.path,
                "the scene has a site and `lunco:atmosphere:body` too, so it gets no sky. A site has the air of the body it lies on: remove `lunco:atmosphere:body`."));
            has_air = false;
            continue;
        }
        if site == () && air.body_id == () {
            out.push(finding("air-without-body", "error", air.path,
                "the scene has no site and names no body, so it has no air. Author `lunco:atmosphere:body` (399 for the Earth), or give the scene a site with `LunCoAnchorAPI`."));
            continue;
        }
        let body = if site == () { air.body_id } else { site.body_id };
        if site == () { has_air = air.body_has_air; }
        if !has_air {
            out.push(finding("air-on-airless-body", "warn", air.path,
                "body " + body.to_string() + " has no air, so `LunCoAtmosphereAPI` does nothing. Remove it, or correct the body."));
        }
    }
    if !has_air { return out; }
    for path in this.flat_domes {
        out.push(finding("air-with-flat-light", "warn", path,
            "the scene has the sky of its air, and this DomeLight without a picture adds a flat light to it. Remove the DomeLight, or author `lunco:atmosphere:enabled = false` on the root prim for a scene without air."));
    }
    out
}

/// A direction consumer exposes the generic `inputs:target_mount_x/y/z` vector.
/// All three components are f64 and come from one provider with matching axes:
/// an environment probe's `outputs:sun_direction_*`, a sight line's
/// `outputs:direction_*`, or an assembly input relay `inputs:*_mount_*`. A
/// spawnable asset may leave the whole vector for its composition to connect.
fn direction_consumer_contract() {
    let out = [];
    for prim in this.prims {
        for issue in this.direction_consumer_findings(prim) { out.push(issue); }
    }
    out
}

fn direction_consumer_findings(prim) {
    let out = [];
    let present = 0;
    for axis in ["x", "y", "z"] {
        if prim.attributes.contains("inputs:target_mount_" + axis) { present += 1; }
    }
    if present == 0 { return out; }
    if present != 3 { out.push(direction_triplet_invalid(prim)); return out; }
    let providers = [];
    let unconnected = 0;
    let valid = true;
    for axis in ["x", "y", "z"] {
        let edge = this.direction_axis_edge(prim, axis);
        if edge.precision != () { out.push(edge.precision); }
        if edge.unconnected { unconnected += 1; }
        if !edge.valid { valid = false; }
        if edge.provider != () { providers.push(edge.provider); }
    }
    if unconnected == 3 && this.stage.root_spawnable == true { return out; }
    if unconnected > 0 || !valid || !direction_single_provider(providers) {
        out.push(direction_triplet_invalid(prim));
    }
    out
}

fn direction_axis_edge(prim, axis) {
    let edge = #{ unconnected: false, valid: true, provider: (), precision: () };
    let name = "inputs:target_mount_" + axis;
    let connection = direction_connection(prim, name);
    if connection == () || connection.sources.len() == 0 {
        edge.unconnected = true;
        return edge;
    }
    if connection.target_type != "double" {
        edge.precision = direction_precision_finding(prim, name);
        edge.valid = false;
    }
    if connection.sources.len() != 1 { edge.valid = false; return edge; }
    edge.provider = this.direction_provider(connection.sources[0].path, axis);
    if edge.provider == () { edge.valid = false; }
    edge
}

fn direction_single_provider(providers) {
    if providers.len() != 3 { return false; }
    providers[0] == providers[1] && providers[1] == providers[2]
}

fn direction_precision_finding(prim, name) {
    finding(
        "direction-input-precision", "error", prim.path + "." + name,
        "Direction components are canonical f64 values; author this input as USD `double` so the connection does not narrow precision.",
    )
}

fn direction_triplet_invalid(prim) {
    finding(
        "direction-input-triplet-invalid", "error", prim.path,
        "`inputs:target_mount_x/y/z` requires one connected double per axis, all from one provider with the matching axis: an EnvironmentProbe's `outputs:sun_direction_*`, a LunCoSightLine's `outputs:direction_*`, or an assembly input relay.",
    )
}

/// The provider prim of one direction-component source, or `()` when the source
/// is not a direction output with the expected axis.
fn direction_provider(source, axis) {
    let split = source.index_of(".");
    if split < 0 { return (); }
    let owner = source.sub_string(0, split);
    let property = source.sub_string(split + 1);
    if this.direction_probe_sun_source(owner, property, axis) { return owner; }
    if this.direction_sight_source(owner, property, axis) { return owner; }
    if direction_relay_source(property, axis) {
        return owner + "." + property.sub_string(0, property.len() - 1);
    }
    ()
}

fn direction_probe_sun_source(owner, property, axis) {
    if property != "outputs:sun_direction_" + axis { return false; }
    this.sight_prim_has_schema(owner, "LunCoEnvironmentProbeAPI")
}

fn direction_sight_source(owner, property, axis) {
    if property != "outputs:direction_" + axis { return false; }
    this.sight_prim_type(owner) == "LunCoSightLine"
}

fn direction_relay_source(property, axis) {
    property.starts_with("inputs:") && property.ends_with("_mount_" + axis)
}

fn direction_connection(prim, name) {
    for connection in prim.connections {
        if connection.name == name { return connection; }
    }
    ()
}

fn sight_prim_type(path) {
    let prim = this.prim_at[path];
    if prim == () { "" } else { prim.type }
}

fn sight_prim_has_schema(path, schema) {
    this.schemas_of(path).contains(schema)
}

/// A connector WIRE only has meaning inside the one generated Modelica island
/// that owns its `connect()` equations. A `connectors:*.connect` authored outside
/// every network root is a PHANTOM WIRE: it reads as wired in USD while no
/// solver ever receives the topology.
///
/// DECLARING a connector is not wiring one. `custom token connectors:p` with no
/// `.connect` is an INTERFACE — the USD spelling of Modelica's `Pin p` — and a
/// catalogue part cannot know whether the vehicle composing it will wire that pin.
/// `components/mobility/motor.usda` declares its pin unconditionally, and a
/// composing rover wires it only inside its selected `power` variant; the
/// catalogue part alone wires nothing and belongs to no network collection.
///
/// MEASURED: reading the declaration as the fault reported 314 errors across the
/// shipped tree — every catalogue motor, plus the tutorials — none of which
/// was fixable without either wiring a power source the part cannot know or
/// stripping the pin from the catalogue part that owns it.
fn connector_requires_network_root() {
    let out = [];
    for program in this.connector_programs {
        if program.connected.is_empty() { continue; }
        let collected = false;
        for scope in this.network_roots {
            for member in scope.members {
                if member == program.path { collected = true; }
            }
        }
        if collected { continue; }
        let m = "connects connectors:* outside a CollectionAPI:components network root — ";
        m += "the wire is authored but no compiler network owns it, so no connect() ";
        m += "equation is generated and the pin is solved as if unconnected. Include ";
        m += "this Modelica program in exactly one network, or drop the connection.";
        out.push(finding("connector-requires-network-root", "error", program.path, m));
    }
    out
}

/// Acausal connections are compiler topology, not a generic runtime signal.
fn connector_requires_modelica() {
    let out = [];
    for program in this.connector_programs {
        if program.source_asset.ends_with(".mo") { continue; }
        let m = "declares connectors:* but is not backed by a Modelica .mo asset — ";
        m += "acausal connectors require the generated Modelica network; use inputs:/outputs: ";
        m += "or LunCoEvent for Rhai, BTXML, and other non-physical programs.";
        out.push(finding("connector-requires-modelica", "error", program.path, m));
    }
    out
}

/// `LunCoProgram` was a concrete type. Programs are an applied capability so
/// they compose onto a `Scope` (or intrinsic owner) instead.
fn unsupported_program_prim_type() {
    let out = [];
    for path in this.unsupported_program_prims {
        let m = "uses unsupported concrete type LunCoProgram — author a Scope with ";
        m += "prepend apiSchemas = [LunCoProgramAPI] and keep the standard info:* source fields.";
        out.push(finding("unsupported-program-prim-type", "error", path, m));
    }
    out
}

/// A declared compiler network with an empty standard component collection.
///
/// It cannot generate equations and would otherwise be silently skipped.
fn empty_component_network() {
    let out = [];
    for scope in this.network_roots {
        // A non-default synthesizer owns the collection contract.  It may
        // legitimately contain physical USD members rather than Modelica
        // facets (for example the authored actuator-wrench allocator), so the
        // generic acausal-network empty check does not apply.
        if !is_modelica_network(scope) { continue; }
        if scope.collection_error != "" || scope.modelica_member_count != 0 { continue; }
        let m = "declares CollectionAPI:components but includes no components —";
        m += " the domain compiler has no equations to compile.";
        m += " Add the Modelica component facets to";
        m += " collection:components:includes or remove the empty network root.";
        out.push(finding("empty-component-network", "error", scope.path, m));
    }
    out
}

/// Preserve native collection errors as structural diagnostics.
fn invalid_collection() {
    let out = [];
    for collection in this.collections {
        if !collection.contains("error") || collection.error == () { continue; }
        out.push(finding("invalid-collection", "error", collection.path,
            "CollectionAPI:" + collection.name + " cannot compute membership: " + collection.error));
    }
    out
}

/// OpenUSD is authoritative for collection membership. Preserve its failure
/// instead of disguising it as an empty compiler network.
fn invalid_component_collection() {
    let out = [];
    for scope in this.network_roots {
        if scope.collection_error == "" { continue; }
        let m = "has an invalid CollectionAPI:components definition — ";
        m += scope.collection_error;
        m += ". Fix its standard collection expansion/include/exclude opinions.";
        out.push(finding("invalid-component-collection", "error", scope.path, m));
    }
    out
}

/// The runtime domain projection rejected the collection-owner decision.
///
/// This is kept separate from collection membership errors: a standard USD
/// collection can be valid while its members still mix incompatible domain
/// roles. The owner is derived from composed role schemas by Rust, so policy
/// reports the exact runtime error without selecting a fallback domain.
fn invalid_network_synthesizer() {
    let out = [];
    for scope in this.network_roots {
        if scope.synthesizer_error == "" { continue; }
        let m = "cannot select a domain owner for its CollectionAPI:components scope — ";
        m += scope.synthesizer_error;
        m += ". Keep the collection members under one domain owner or author an explicit LunCoDomainSynthesisAPI contract.";
        out.push(finding("invalid-network-synthesizer", "error", scope.path, m));
    }
    out
}

/// Network members are compiler inputs, so only source-backed Modelica
/// programs belong in the collection working set.
fn invalid_network_program_source() {
    let out = [];
    for scope in this.network_roots {
        if !is_modelica_network(scope) { continue; }
        for member in scope.invalid_program_sources {
            let m = "is not a sourceAsset-backed .mo program —";
            m += " set info:implementationSource = sourceAsset and author a Modelica source asset,";
            m += " or remove the prim from CollectionAPI:components.";
            out.push(finding("invalid-network-program-source", "error", member, m));
        }
    }
    out
}

/// Scalar causal Modelica members cannot silently select one source from a USD
/// connection list.
fn invalid_modelica_causal_cardinality() {
    let out = [];
    for scope in this.network_roots {
        // Boundary cardinality is part of the selected synthesizer's public
        // contract.  Only the default acausal-network synthesizer promises
        // scalar Modelica input/output semantics here.
        if !is_modelica_network(scope) { continue; }
        for property in scope.invalid_causal_properties {
            let m = "has invalid causal connection cardinality —";
            m += " a scalar Modelica input accepts at most one source and a network output requires exactly one.";
            out.push(finding("invalid-modelica-causal-cardinality", "error", property, m));
        }
    }
    out
}

/// Once OpenUSD resolves forwarding to the ultimate source, two boundary
/// properties with that same source cannot be distinguished safely.
fn ambiguous_modelica_boundary() {
    let out = [];
    for scope in this.network_roots {
        if !is_modelica_network(scope) { continue; }
        for subject in scope.ambiguous_boundary_sources {
            let m = "has multiple network inputs resolving to one composed source —";
            m += " preserve distinct boundary sources or insert an explicit causal Modelica block.";
            out.push(finding("ambiguous-modelica-boundary", "error", subject, m));
        }
    }
    out
}

/// A connector outside the collection would otherwise be omitted from the
/// generated Modelica wrapper, changing Kirchhoff topology silently.
fn dangling_network_connector() {
    let out = [];
    for scope in this.network_roots {
        if !is_modelica_network(scope) { continue; }
        for connector in scope.dangling_connectors {
            let m = "targets a connector outside its CollectionAPI:components working set —";
            m += " include the target component or move the connection into the correct network root.";
            out.push(finding("dangling-network-connector", "error", connector, m));
        }
    }
    out
}

/// The lowest world Y of everything `path` can touch the world with, or `()` when
/// the body states no collider bounds. `()` means UNKNOWN and must not be compared
/// — a body with no collider is not a body whose foot is too high.
fn lowest_y(path) {
    for b in this.bodies {
        if b.path != path { continue; }
        if b.collider_min.len() != 3 { return (); }
        return b.collider_min[1];
    }
    ()
}

/// How far `path` reaches — its longest collider dimension, or `()` if unknown.
///
/// A proxy for the lever arm between a leg's pivot and its foot, which is what
/// turns an attitude change into vertical travel at the contact. Using it keeps
/// clearance rules SCALE-RELATIVE: the same rule has to serve a 7 m landing strut
/// and a 0.2 m suspension link, and any absolute margin is wrong for one of them.
fn reach_of(path) {
    for b in this.bodies {
        if b.path != path { continue; }
        if b.collider_min.len() != 3 { return (); }
        let r = b.collider_max[0] - b.collider_min[0];
        let dy = b.collider_max[1] - b.collider_min[1];
        let dz = b.collider_max[2] - b.collider_min[2];
        if dy > r { r = dy; }
        if dz > r { r = dz; }
        return r;
    }
    ()
}

/// A part with its own body, mounted inside another body, held by no joint.
///
/// THE ONE THAT SHIPPED. `components/mobility/motor.usda` applied
/// `PhysicsRigidBodyAPI`; four motors per rover were children of the chassis
/// body; no joint named them. Each was therefore a SEPARATE free body: they fell
/// through the hull on the first physics step and were left on the ground. Every
/// rover still drove, steered and made top speed, so no test and no log said a
/// word — the bug was found in a screenshot.
///
/// Why nesting alone is not the error: nesting-plus-joint is how this engine
/// mounts a wheel (`Wheel_FL` under the chassis + a `PhysicsRevoluteJoint`), and
/// the loader deliberately does not consult ancestry for that reason. The joint
/// is what attaches; the hierarchy is only namespace. Robotics says the same in
/// every dialect — URDF lumps a fixed-jointed link into its parent's inertia,
/// MJCF treats a jointless nested body as welded, and neither has any notion of a
/// link inside a link attached to nothing.
fn nested_body_no_joint() {
    // Prims the ENGINE realizes rather than the joint graph. A wheel carrying
    // `PhysxVehicleWheelAPI` is one: in the `physical` drivetrain it gets a
    // revolute joint, and in `raycast` the spawner deliberately gives it neither
    // body nor collider and drives it from the suspension cast
    // (`lunco-mobility`, `sync_raycast_wheel_physics_pose`). Both are correct and
    // neither is "a part held by nothing", so the rule would otherwise fire on
    // every raycast rover we ship — and a rule that fires on everything is read
    // by no one. That wheels STAY ON is checked where it belongs, by simulating
    // it: `scenes/tests/parts_attached.usda`.
    let engine_realized = "PhysxVehicleWheelAPI";

    let out = [];
    for b in this.bodies {
        if b.host_body == "" { continue; }
        if b.jointed { continue; }
        // A disabled body is unmoving collision geometry, not a free body: it
        // cannot fall out of anything, so it is not this rule's business.
        if !b.simulated { continue; }
        if this.schemas_of(b.path).contains(engine_realized) { continue; }
        // Built by successive `+=`: rhai caps EXPRESSION complexity, and one long
        // concatenation chain fails to COMPILE — which would take the whole
        // policy down, not just this rule.
        let m = "applies PhysicsRigidBodyAPI inside the body <" + b.host_body + ">";
        m += " but no joint names it — it is a SEPARATE body held by nothing";
        m += " and will fall out of the vehicle.";
        m += " Either drop PhysicsRigidBodyAPI (an internal part is mass + geometry,";
        m += " and its colliders fold into the host body)";
        m += " or author a joint fixing it to <" + b.host_body + ">.";
        out.push(finding("nested-body-no-joint", "error", b.path, m));
    }
    out
}

/// A part under a body that authors mass but carries no enabled collider.
///
/// UsdPhysics counts only enabled colliders toward a body's implicit mass, so
/// this mass is silently absent from the vehicle.
fn mass_without_collider() {
    let out = [];
    for part in this.mass_parts {
        if part.point_mass || part.enabled_colliders > 0 { continue; }
        let m = "authors physics:mass = " + part.mass + " inside the body <" + part.body + ">";
        m += " but has no enabled collider beneath it. UsdPhysics counts only enabled";
        m += " colliders toward a body's mass, so this mass is absent from the body.";
        m += " Apply PhysicsCollisionAPI to the part's geometry, or make it an explicit";
        m += " point mass with LunCoMassContributionAPI, physics:diagonalInertia,";
        m += " physics:principalAxes and physics:centerOfMass.";
        out.push(finding("mass-without-collider", "error", part.path, m));
    }
    out
}

/// An explicit `LunCoMassContributionAPI` point mass that contains colliders.
///
/// Its authored mass, inertia and centre of mass describe the whole point
/// mass, so colliders beneath it have no consistent share; the physics owner
/// faults the body at load.
fn mass_contribution_with_collider() {
    let out = [];
    for part in this.mass_parts {
        if !part.point_mass || part.enabled_colliders == 0 { continue; }
        let m = "is a LunCoMassContributionAPI point mass inside the body <" + part.body + ">";
        m += " but contains " + part.enabled_colliders + " enabled collider(s). A point mass";
        m += " carries its own mass, inertia and centre of mass, so the body faults at load.";
        m += " Move the colliders out of it, or author it as a massed part without";
        m += " LunCoMassContributionAPI.";
        out.push(finding("mass-contribution-with-collider", "error", part.path, m));
    }
    out
}

/// A joint naming a prim that is not a body.
///
/// The joint is dropped at load and the mechanism silently becomes rigid (or
/// free). The symptom appears in the vehicle's behaviour, far from the typo.
fn joint_target_not_a_body() {
    let out = [];
    for j in this.joints {
        for m in j.missing {
            let msg = "names <" + m + "> as one of its bodies, but that prim applies";
            msg += " no PhysicsRigidBodyAPI and hangs under nothing that does";
            msg += " (or does not exist) — the joint is dropped at load and the";
            msg += " mechanism is silently rigid. Naming a non-body is FINE when it";
            msg += " sits under a body: the endpoint resolves to the nearest ancestor,";
            msg += " which is how a mounted mechanism names a host it cannot know.";
            out.push(finding("joint-target-not-a-body", "error", j.path, msg));
        }
    }
    out
}

/// A simulated, non-kinematic body with no collider anywhere in its subtree.
///
/// It cannot touch the world: it accelerates under gravity and leaves the scene.
/// A WARN, not an ERROR — a body held entirely by joints, or driven by a program,
/// is a legitimate if rare construction, and a linter that cries wolf is one
/// nobody reads.
fn dynamic_body_no_collider() {
    let out = [];
    for b in this.bodies {
        if !b.simulated || b.kinematic { continue; }
        // A jointed colliderless link is a valid articulated mechanism part. The
        // constraint, not world contact, is what keeps it with its host. This is
        // the same topology the loader consumes, so do not report it as a free
        // body here.
        if b.jointed { continue; }
        // Raycast wheels are deliberately not rigid-body/collider shapes: their
        // suspension cast and analytic tyre model provide the contact. The
        // PhysxVehicleWheelAPI is the authored fact that selects that realization.
        if this.schemas_of(b.path).contains("PhysxVehicleWheelAPI") { continue; }
        if b.subtree_collider { continue; }
        let m = "is a dynamic body with no PhysicsCollisionAPI in its subtree —";
        m += " it cannot touch anything and will accelerate out of the scene";
        m += " unless a joint or a program holds it.";
        out.push(finding("dynamic-body-no-collider", "warn", b.path, m));
    }
    out
}

/// `PhysicsMassAPI` on a prim that is not a body and sits inside no body.
///
/// Authored mass that reaches nothing. Written against `facts.prims` — the
/// generic projection — rather than a bespoke fact, which is the pattern for
/// every rule after the first three: ask the stage, do not ask for new Rust.
fn mass_outside_any_body() {
    // Path prefixes of every body, so "inside a body" is a string test rather
    // than a second projection.
    let body_paths = [];
    for b in this.bodies { body_paths.push(b.path); }

    let out = [];
    for p in this.prims {
        if !p.schemas.contains("PhysicsMassAPI") { continue; }
        if body_paths.contains(p.path) { continue; }
        let inside = false;
        for bp in body_paths {
            if p.path.starts_with(bp + "/") { inside = true; }
        }
        if inside { continue; }
        let m = "applies PhysicsMassAPI but is not a rigid body and sits inside none —";
        m += " the authored mass reaches no solver.";
        m += " Mount it under the body it belongs to, or give it a body and a joint.";
        out.push(finding("mass-outside-any-body", "warn", p.path, m));
    }
    out
}

/// `physics:diagonalInertia` and `physics:principalAxes` are one statement.
///
/// The moments are stated ALONG the principal axes, so UsdPhysics treats the
/// two as a pair and OpenUSD's physics validator reports one without the other
/// as an error. LunCoSim reads a lone inertia along the prim's own axes; another
/// runtime may drop the tensor and compute one from the colliders. A WARN: the
/// scene behaves here, and stops being portable.
fn inertia_principal_axes_unpaired() {
    let out = [];
    for part in this.mass_inertia {
        if part.diagonal_inertia_authored == part.principal_axes_authored { continue; }
        let m = "";
        if part.diagonal_inertia_authored {
            m += "authors physics:diagonalInertia without physics:principalAxes.";
            m += " The moments are stated along the principal axes, so UsdPhysics";
            m += " needs both; LunCoSim takes the prim's own axes, and OpenUSD's";
            m += " validator rejects the pair. Author";
            m += " quatf physics:principalAxes = (1, 0, 0, 0) when the moments are";
            m += " along the prim's axes, or the real principal frame.";
        } else {
            m += "authors physics:principalAxes without physics:diagonalInertia.";
            m += " The axes orient moments that are not stated, so they have no";
            m += " effect. Author physics:diagonalInertia, or remove the axes.";
        }
        out.push(finding("inertia-principal-axes-unpaired", "warn", part.path, m));
    }
    out
}

/// A shape that holds other shapes.
///
/// A Gprim is a leaf in USD: its extent and visibility describe itself, so a
/// shape nested in it cannot be hidden, bounded or instanced on its own, and
/// OpenUSD's geometry validator reports each inner prim as an error. LunCoSim
/// draws and collides both; the stage is not valid for another tool. A WARN.
///
/// Reported ONCE per outer shape, on that shape: one Xform above it repairs
/// every shape inside.
fn shape_under_shape() {
    let outer = #{};
    for shape in this.nested_gprims {
        if !outer.contains(shape.ancestor) {
            let entry = #{};
            entry.type = shape.ancestor_type;
            entry.shapes = [];
            outer[shape.ancestor] = entry;
        }
        outer[shape.ancestor].shapes.push(shape.path);
    }
    let out = [];
    for path in outer.keys() {
        let entry = outer[path];
        let m = "is a " + entry.type + " with " + entry.shapes.len();
        m += " shape(s) below it, first <" + entry.shapes[0] + ">. A USD shape is a";
        m += " leaf: its extent and visibility cannot account for a shape inside it,";
        m += " and OpenUSD's validator rejects the nesting. Put this shape and the";
        m += " inner ones side by side under one Xform.";
        out.push(finding("shape-under-shape", "warn", path, m));
    }
    out
}

/// A model kind that is not in the model hierarchy.
///
/// USD's model hierarchy is contiguous from the root: a prim of kind
/// component, group or assembly is a model only when every ancestor is a group
/// or an assembly. A plain prim between them, or a component around them, ends
/// the hierarchy; USD then answers that the inner prims are not models, so
/// model traversal, asset resolution by model and instancing by kind skip them.
///
/// Reported ONCE per prim that breaks the chain, on that prim, because that is
/// where the repair is. An inner prim whose parent is a group kind is not
/// reported: its hierarchy breaks higher up, and that prim says so.
fn kind_outside_model_hierarchy() {
    let breaks = #{};
    for prim in this.model_kinds {
        if !prim.model_kind || prim.in_model_hierarchy || prim.parent_group_kind { continue; }
        if !breaks.contains(prim.parent) {
            let entry = #{};
            entry.kind = prim.parent_kind;
            entry.models = [];
            breaks[prim.parent] = entry;
        }
        breaks[prim.parent].models.push(prim.path);
    }
    let out = [];
    for parent in breaks.keys() {
        let entry = breaks[parent];
        let m = "";
        if entry.kind == "" {
            m += "authors no kind";
        } else {
            m += "has kind = \"" + entry.kind + "\", which is not a group kind,";
        }
        m += " but holds " + entry.models.len() + " model prim(s), first <";
        m += entry.models[0] + ">. A component, group or assembly is a USD model";
        m += " only when every ancestor is a group or an assembly, so those prims";
        m += " are not models. Author kind = \"group\" or \"assembly\" on this prim,";
        m += " or make the inner prims kind = \"subcomponent\".";
        out.push(finding("kind-outside-model-hierarchy", "warn", parent, m));
    }
    out
}

/// An authored `lunco:` property that no registered schema declares.
///
/// The `lunco:` namespace is the project schema's: a name in it is either a
/// contract some reader consumes, which the schema must declare, or a typo that
/// nothing reads. Neither is visible at runtime. A WARN.
///
/// Three namespaces are keyed by a name the author chooses — a script
/// parameter, a port — so no schema can list their members.
fn lunco_property_undeclared() {
    let keyed = ["lunco:param:", "lunco:factor:", "lunco:offset:"];
    let out = [];
    for property in this.unregistered_properties {
        let open = false;
        for prefix in keyed {
            if property.name.starts_with(prefix) { open = true; }
        }
        if open { continue; }
        let m = "authors " + property.name + ", which no registered schema declares.";
        m += " Check the spelling against the LunCo schema. A value only a script";
        m += " reads belongs in lunco:param:<key> or a program inputs: port; a name";
        m += " the engine reads must be declared in";
        m += " crates/lunco-usd-authoring/schema/schema.usda.";
        out.push(finding("lunco-property-undeclared", "warn", property.path, m));
    }
    out
}

/// The prim a connection source names: the path before the property.
fn source_prim(source) {
    let dot = source.index_of(".");
    if dot < 0 { return source; }
    source.sub_string(0, dot)
}

/// A wheel's complete axle inertia as the wheel reader derives it: the authored
/// `physxVehicleWheel:moi`, or a solid disk from mass and radius when that is
/// zero. In kg and the stage's own length unit; `()` when not authored.
fn wheel_axle_inertia(reals) {
    let moi = reals["physxVehicleWheel:moi"];
    if moi == () || moi > 0.0 { return moi; }
    let mass = reals["physxVehicleWheel:mass"];
    let radius = reals["physxVehicleWheel:radius"];
    if mass == () || radius == () { return (); }
    0.5 * mass * radius * radius
}

/// The drivetrain wiring of a stage, in one pass over the generic prims.
///
/// `reals` holds each program's authored real values. `links` holds, for each
/// program, the programs its `connectors:` wires reach, in both directions: the
/// rotational network. `torque` holds the program whose output drives each
/// `inputs:tau_ref`. `wheels` holds each wheel with the shaft program that
/// drives its `inputs:drive` and whether it is a rigid body of its own.
fn drivetrain_wiring(prims) {
    let reals = #{};
    let links = #{};
    let torque = #{};
    let wheels = [];
    for prim in prims {
        let is_wheel = prim.schemas.contains("PhysxVehicleWheelAPI");
        if !is_wheel && !prim.schemas.contains("LunCoProgramAPI") { continue; }
        if !is_wheel { reals[prim.path] = prim.reals; }
        for connection in prim.connections {
            if connection.sources.len() != 1 { continue; }
            let other = source_prim(connection.sources[0].path);
            if is_wheel {
                if connection.name != "inputs:drive" { continue; }
                let wheel = #{};
                wheel.path = prim.path;
                wheel.shaft = other;
                wheel.reals = prim.reals;
                wheel.jointed = prim.schemas.contains("PhysicsRigidBodyAPI");
                wheels.push(wheel);
            } else if connection.name == "inputs:tau_ref" {
                torque[prim.path] = other;
            } else if connection.name.starts_with("connectors:") {
                if !links.contains(prim.path) { links[prim.path] = []; }
                if !links.contains(other) { links[other] = []; }
                links[prim.path].push(other);
                links[other].push(prim.path);
            }
        }
    }
    let wiring = #{};
    wiring.reals = reals;
    wiring.links = links;
    wiring.torque = torque;
    wiring.wheels = wheels;
    wiring
}

/// The motor and reduction behind one shaft: every program on the shaft's
/// rotational network, the product of the gear ratios and efficiencies on it,
/// the one motor that drives a torque source on it, and that motor's
/// `motor_slope`: the torque it loses per rad/s, from its nameplate.
///
/// `()` when the stage does not state the whole chain (a gear without an
/// authored ratio and positive efficiency, no motor or several, or a motor
/// without its authored stall torque and no-load speed) and when the network
/// authors `lunco:program:communicationPeriod`.
fn drivetrain_behind(wiring, shaft) {
    let network = [shaft];
    let visited = 0;
    while visited < network.len() {
        let here = network[visited];
        visited += 1;
        if !wiring.links.contains(here) { continue; }
        for other in wiring.links[here] {
            if !network.contains(other) { network.push(other); }
        }
    }
    let train = #{};
    train.ratio = 1.0;
    train.efficiency = 1.0;
    train.motor = "";
    for path in network {
        let values = wiring.reals[path];
        if values != () && values.contains("lunco:program:communicationPeriod") { return (); }
        if values != () && values.contains("inputs:ratio") {
            if !values.contains("inputs:eta") || values["inputs:eta"] <= 0.0 { return (); }
            train.ratio *= values["inputs:ratio"];
            train.efficiency *= values["inputs:eta"];
        }
        if !wiring.torque.contains(path) { continue; }
        if train.motor != "" { return (); }
        train.motor = wiring.torque[path];
    }
    if train.motor == "" { return (); }
    let motor = wiring.reals[train.motor];
    if motor == () { return (); }
    if !motor.contains("inputs:stall_torque") || !motor.contains("inputs:no_load_speed") {
        return ();
    }
    let stall_torque = motor["inputs:stall_torque"];
    let no_load_speed = motor["inputs:no_load_speed"];
    let resistance = motor["inputs:resistance_scale"];
    if resistance == () { resistance = 1.0; }
    if stall_torque <= 0.0 || no_load_speed <= 0.0 || resistance <= 0.0 { return (); }
    train.motor_slope = stall_torque / (no_load_speed * resistance);
    train
}

/// Four decimals: enough for an inertia in kg m^2 and a step in seconds.
fn rounded(value) {
    (value * 10000.0).round() / 10000.0
}

/// A lower bound to four decimals, never rounded below the bound itself.
fn rounded_up(value) {
    (value * 10000.0).ceiling() / 10000.0
}

/// An axle too light for the motor that drives it.
///
/// A DC motor's torque falls with its speed, so through the reduction it acts on
/// the axle as a damper of
///
///     c = ratio^2 * stall_torque / (no_load_speed * resistance_scale * efficiency)
///
/// in N m s/rad. The efficiency divides because the axle back-drives the gear on
/// half of every swing. The motor model and the physics engine exchange values
/// once per simulation step, so this damper answers an old speed. With axle
/// inertia J, step dt and a = c*dt/J the free axle's speed follows
///
///     raycast wheel:  w[n+2] = w[n+1] - a*w[n]      stable below a = 1
///     jointed wheel:  w[n+3] = w[n+2] - a*w[n]      stable below a = 0.618
///
/// and rings with a falling amplitude above 1/4 and 4/27. A jointed wheel, its
/// own rigid body on a revolute joint, publishes its speed before the step is
/// integrated, which is one more step of delay.
///
/// Tyre contact adds damping that the engine solves inside the step, so a loaded
/// wheel tolerates more; a wheel that leaves the ground or grips little does
/// not. The axle inertia is the wheel's complete `physxVehicleWheel:moi`, which
/// includes the rotor and gear train reflected through the reduction. Values
/// come from the authored drivetrain parts (`DCMotor`, `GearRatio`, `Torque`,
/// `AvianShaft`). Not judged: a chain the stage does not state in full, and a
/// network with an authored `lunco:program:communicationPeriod`, which holds the
/// torque for longer than a step.
fn axle_inertia_too_small() {
    let out = [];
    let meters = this.stage.meters_per_unit;
    if meters == () || this.stage.fixed_hz <= 0.0 { return out; }
    let dt = 1.0 / this.stage.fixed_hz;
    // Motor and gear values are SI program parameters; the wheel's inertia is
    // in kg and the stage's length unit squared.
    let si = meters * meters;
    let unit = if meters == 1.0 { " kg m^2" } else { " kg (stage unit)^2" };
    let wiring = drivetrain_wiring(this.prims);
    for wheel in wiring.wheels {
        let inertia = wheel_axle_inertia(wheel.reals);
        if inertia == () || inertia <= 0.0 { continue; }
        let train = drivetrain_behind(wiring, wheel.shaft);
        if train == () { continue; }
        let stable = if wheel.jointed { 0.618 } else { 1.0 };
        let steady = if wheel.jointed { 4.0 / 27.0 } else { 0.25 };
        let damper = train.ratio * train.ratio * train.motor_slope / train.efficiency;
        let gain = damper * dt / (inertia * si);
        if gain <= steady { continue; }
        let m = "has an axle inertia of " + rounded(inertia) + unit + ", too small for";
        m += " the motor <" + train.motor + "> that drives it. Through a reduction of ";
        m += rounded(train.ratio) + " at efficiency " + rounded(train.efficiency);
        m += " the motor acts on the axle as a damper of " + rounded(damper);
        m += " N m s/rad, and it answers a speed that is ";
        m += if wheel.jointed { "three" } else { "two" };
        m += " steps of " + rounded(dt) + " s old. ";
        if gain >= stable {
            m += "Off the ground the wheel speed swings wider and wider.";
        } else {
            m += "Off the ground the wheel speed overshoots its target and rings.";
        }
        m += " Author physxVehicleWheel:moi above ";
        m += rounded_up(damper * dt / stable / si) + unit + " to be stable, and at least ";
        m += rounded_up(damper * dt / steady / si) + unit + " not to ring; it is the";
        m += " complete axle inertia, rotor and gears included. A lower gear ratio or a";
        m += " higher physxScene:timeStepsPerSecond has the same effect.";
        let severity = if gain >= stable { "warn" } else { "info" };
        out.push(finding("axle-inertia-too-small", severity, wheel.path, m));
    }
    out
}

/// A sprung leg whose own structure reaches the ground before its foot does.
///
/// THE ONE THAT COST A DAY. The descent lander's footpad cleared its strut's
/// bottom corner by 6.6 mm on an 11 m vehicle. Touchdown tipped the leg a fraction
/// of a degree, the strut's corner took the ground, and that rigid contact LATCHED:
/// the vehicle stood on its shins. Every spring read 0 N at 0 stroke while carrying
/// a lander, and the gear settled by bending the prismatic's angular lock ~2°
/// instead of sliding along it. Nothing failed and nothing logged — the vehicle sat
/// level, at a plausible height, at rest. It reads as a sign error in the joint and
/// is nothing of the kind.
///
/// A suspension has exactly ONE intended load path: foot -> spring -> chassis. Any
/// second way for the leg to reach the ground wins, because it is rigid and the
/// spring is not, and it latches on the first frame it grazes.
///
/// Why this is decidable here and nowhere else: it is a fact about composed
/// TRANSFORMS and collider EXTENTS, not about schemas — a leg can be perfectly
/// well-formed, validate clean, and still land on its shins. That is why
/// `collider_min` exists.
///
/// Scope is deliberately narrow: a prismatic carrying a linear drive IS a spring,
/// and the body that spring's member carries through a further joint is its FOOT.
/// Raycast wheels have no such joint and revolute-driven wheels are not prismatic,
/// so this cannot fire on a rover.
fn sprung_foot_not_lowest() {
    let out = [];
    for j in this.joints {
        if j.type != "PhysicsPrismaticJoint" { continue; }
        if !this.schemas_of(j.path).contains("PhysicsDriveAPI:linear") { continue; }
        if j.bodies.len() < 2 { continue; }
        let strut = j.bodies[1];
        let sy = this.lowest_y(strut);
        if sy == () { continue; }
        let reach = this.reach_of(strut);
        if reach == () { continue; }
        for f in this.feet_of(j.path, strut, sy, reach) { out.push(f); }
    }
    out
}

/// Every finding for the feet `strut` carries. Split out because rhai caps
/// expression complexity CUMULATIVELY over a function body: the same code inlined
/// as a second nested loop fails to COMPILE, which takes the whole policy down and
/// leaves the linter silently registering nothing.
fn feet_of(jpath, strut, sy, reach) {
    let out = [];
    for k in this.joints {
        if k.bodies.len() < 2 { continue; }
        if k.bodies[0] != strut { continue; }
        let foot = k.bodies[1];
        let fy = this.lowest_y(foot);
        if fy == () { continue; }
        let r = clearance(jpath, strut, foot, sy, fy, reach);
        if r != () { out.push(r); }
    }
    out
}

/// Judge one strut/foot pair. `()` when the foot is properly proud of the strut.
fn clearance(jpath, strut, foot, sy, fy, reach) {
    if fy >= sy {
        let m = "carries <";
        m += foot;
        m += "> as its foot, but the sprung member <";
        m += strut;
        m += "> reaches LOWER (";
        m += sy;
        m += " vs ";
        m += fy;
        m += "). The strut grounds first and carries the vehicle rigidly:";
        m += " the spring never sees the landing, reads 0 N at 0 stroke, and the";
        m += " gear settles by bending this joint's angular lock instead of stroking.";
        m += " Extend the foot BELOW the strut's tip rather than centring it on the tip.";
        return finding("sprung-foot-not-lowest", "error", jpath, m);
    }
    // ONE DEGREE of attitude, in metres at this leg's own scale: sin(1°)*reach.
    // A clearance thinner than that is closed by a tip too small to see on a
    // screenshot, so it is not a margin — it is a coincidence. This is an ERROR
    // rather than a warning because it is the form the bug actually SHIPPED in:
    // the foot was lower, by 6.6 mm, and the gear still stood on its shins.
    let gap = sy - fy;
    let need = reach * 0.01745;
    if gap < need {
        let m = "clears its foot <";
        m += foot;
        m += "> by only ";
        m += gap;
        m += " m across a reach of ";
        m += reach;
        m += " m — under one degree of attitude (";
        m += need;
        m += " m). A tip that small puts the strut on the ground, the contact";
        m += " latches, and the spring leaves the load path: 0 N at 0 stroke while";
        m += " the vehicle stands on it, level and at a plausible height.";
        m += " Deepening the foot in place does NOT help — it demands a larger";
        m += " rotation to reach the ground, which brings the strut down faster.";
        m += " Move the foot BELOW the strut's tip.";
        return finding("sprung-foot-thin-clearance", "error", jpath, m);
    }
    ()
}

/// A rigid body prim that is also its own shaped geometry.
///
/// `UsdGeomCube` carries only a uniform `size`, so a rectangular part gets faked
/// with a non-uniform `xformOp:scale`. Put that on the BODY prim and the body's
/// frame is no longer usable: every child inherits the stretch, so nothing can be
/// mounted on the part without being deformed by it. Authors then place the
/// neighbouring part in VEHICLE coordinates instead — writing the same geometry a
/// second time, in a second frame, free to drift from the first. That is how a
/// landing strut and the footpad meant to carry it ended up 6.6 mm apart with
/// nothing relating the two numbers.
///
/// The fix is not to delete the scale but to MOVE it: make the body an `Xform`
/// frame and put the geometry in a child, where a shaping transform belongs.
/// Better still, use a primitive that carries real dimensions — `Cylinder`,
/// `Capsule`, `Sphere` have `radius`/`height` in metres and need no scale at all.
///
/// A WARN, not an error: a lone test rig with no children and nothing to clear is
/// harmed by none of this, and a rule that fails a build over a fixture is a rule
/// people switch off. The consequence that IS always wrong has its own rule —
/// `sprung-foot-not-lowest`.
fn body_is_its_own_scaled_mesh() {
    let out = [];
    for b in this.bodies {
        if !b.scale_nonuniform { continue; }
        let m = "is a rigid body carrying a non-uniform xformOp:scale, so its frame";
        m += " stretches anything placed in it and no part can be mounted on it.";
        m += " Make this prim an Xform frame and move the geometry (and the scale)";
        m += " into a child — or use a Cylinder/Capsule/Sphere, which carry real";
        m += " radius/height and need no scale.";
        out.push(finding("body-is-its-own-scaled-mesh", "warn", b.path, m));
    }
    out
}

/// An authored `physics:filteredPairs` that filters nothing.
///
/// Three ways for the rel to be inert, all of them silent at runtime for as long
/// as anyone watches:
///
///   names a prim that is not on the stage  a typo. The loader reports it after
///       600 physics ticks — ten seconds into a run nobody is reading — and the
///       pair collides the whole time.
///   names nothing at all                   the API applied with an empty rel.
///   names a shape of the SAME body         two colliders of one compound never
///       collide with each other anyway, so the pair reads as protection and is
///       not. The pair that needed authoring is still unauthored.
///
/// All decidable from the stage alone, and all invisible in a screenshot: the
/// symptom is a vehicle that pushes itself apart, which reads as bad tuning.
fn filtered_pair_is_inert() {
    let out = [];
    for fp in this.filtered_pairs {
        if fp.targets.is_empty() {
            let m = "applies PhysicsFilteredPairsAPI but names nothing in";
            m += " physics:filteredPairs — the pair it was meant to protect still";
            m += " collides. Name the prim it must not touch, or drop the schema.";
            out.push(finding("filtered-pair-empty", "warn", fp.path, m));
        }
        for t in fp.missing {
            let m = "filters against <" + t + ">, which is not a prim on this stage";
            m += " — the pair is never filtered and the parts collide. Check the";
            m += " path.";
            out.push(finding("filtered-pair-target-missing", "error", fp.path, m));
        }
        for i in 0..fp.targets.len() {
            let own = fp.target_owners[i];
            if own == "" || own != fp.owner { continue; }
            let m = "filters against <" + fp.targets[i] + ">, which belongs to the";
            m += " same body <" + own + "> — both are colliders of one compound";
            m += " shape, and a body never collides with itself. This filters";
            m += " nothing; the pair you meant is between two DIFFERENT bodies.";
            out.push(finding("filtered-pair-same-body", "warn", fp.path, m));
        }
    }
    out
}

/// A `PhysicsCollisionGroup` that groups nothing, or filters against nothing.
///
/// The group form of `filtered-pair-is-inert`, and the same silence: a collection
/// whose include names a prim that was renamed matches NO members, so the group
/// exists, the filter resolves, and not one collider is on it. Nothing in a log
/// says so — the parts simply keep colliding, which reads as bad tuning.
///
/// `filteredGroups` naming a prim that is not itself a `PhysicsCollisionGroup` is
/// the same mistake one level up: the rel points at the rover, or at the scope
/// holding the groups, instead of at a group.
fn collision_group_is_inert() {
    let out = [];
    for g in this.collision_groups {
        if g.includes.is_empty() {
            let m = "is a PhysicsCollisionGroup whose collection:colliders includes";
            m += " nothing, so no collider is in it and the filters below it do";
            m += " nothing. Add the prims it is meant to group.";
            out.push(finding("collision-group-empty", "warn", g.path, m));
        }
        for t in g.missing_includes {
            let m = "groups <" + t + ">, which matches no prim on this stage — that";
            m += " part of the group is empty and whatever it was meant to protect";
            m += " still collides.";
            out.push(finding("collision-group-include-missing", "error", g.path, m));
        }
        for t in g.missing_filtered {
            let m = "filters against <" + t + ">, which is not a PhysicsCollisionGroup";
            m += " — physics:filteredGroups names GROUPS, not the prims in them, so";
            m += " this filter is dropped.";
            out.push(finding("collision-group-filter-not-a-group", "error", g.path, m));
        }
    }
    out
}
