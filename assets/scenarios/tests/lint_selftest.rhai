// ── The linter, linted ──────────────────────────────────────────────────────
//
// TEST-ONLY. Runs against `scenes/tests/lint_selftest.usda`, which is authored
// wrong on purpose.
//
// WHAT IT GUARDS. The whole lint chain, end to end and in one place:
//
//   facts (Rust: lunco-usd-avian::physics_facts)
//     → hook `lint.usd`
//       → rules (rhai: assets/scripting/policy/lint_usd.rhai)
//         → LintReport
//           → the `GetDiagnostics` query
//
// Any link breaking gives the same symptom — no findings — and "clean scene" and
// "linter not running" are indistinguishable from the outside. That is why the
// scene contains known faults: this test asserts they are FOUND, by rule id.
//
// It also asserts the CORRECT construction stays silent. A nested body that is
// jointed is how every rover mounts a wheel; a rule that fires on it would bury
// every real finding in false positives, so `/LintSelftest/Vehicle/Wheel` must
// appear in no finding at all.
//
// NOTHING LINTS ON LOAD — the linter is a verb. This scenario calls it exactly as
// a user would:
//
//     cmd("RunLint", #{})            // or the tagged ExecuteCommand envelope over HTTP/MCP
//     query("GetDiagnostics", #{ scope: "loaded_stages" })
//
// An editor or preflight command repeats the same pair after an authored change;
// this test deliberately invokes it once and has no per-tick lint monitor.
//
// HOW FAILURE IS SIGNALLED: `emit("LINT_SELFTEST", "PASS"|"FAIL")`.

/// Findings whose stable diagnostic `code` matches, as an array.
fn by_code(findings, code) {
    let out = [];
    for f in findings {
        if f.code == code { out.push(f); }
    }
    out
}

/// Whether any finding names `subject`.
fn mentions(findings, subject) {
    for f in findings {
        if f.subject == subject { return true; }
    }
    false
}

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["GetDiagnostics"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.t = 0.0;
    // The malformed leg is kinematic because this scene tests authored lint
    // facts. The independent escape_containment scene owns the dynamic escape
    // boundary, so this scenario can complete its lint verdict deterministically.
    this.lint_at = 0.0;
    this.phase = "start";

    print("[lint-selftest] ── the linter, linted ─────────────────────────");

    // The malformed network guides are lint inputs, not runtime participants, so
    // they must produce findings without producing live co-simulation faults.
    // The assertions below pin those findings by rule and subject; if the
    // malformation is tidied away, this scene still fails visibly.
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    this.t += dt();
    if this.phase == "start" {
        if this.t < this.lint_at { return; }
        // 1. RUN it. Nothing has linted anything up to this point.
        cmd("RunLint", #{});
        this.phase = "wait";
        return;
    }

    // RunLint publishes a pending scope before queued scene inspection runs.
    // Read only the terminal snapshot; pending is not evidence of a clean scene.
    let report = query("GetDiagnostics", #{ scope: "loaded_stages" });
    if report == () {
        if this.t < 10.0 { return; }
        fail_fast("GetDiagnostics returned no loaded-stage report",
            "LINT SELFTEST", "LINT_SELFTEST");
        return;
    }
    if report.available != true || report.complete != true {
        if this.t < 10.0 { return; }
        fail_fast("GetDiagnostics loaded-stage report did not complete; state=" + report.state,
            "LINT SELFTEST", "LINT_SELFTEST");
        return;
    }
    this.phase = "done";

    let findings = report.diagnostics;
    print("[lint-selftest] " + report.errors + " error(s), " + report.warnings +
          " warning(s), " + findings.len() + " finding(s)");
    for f in findings {
        print("[lint-selftest]   " + f.severity + "  " + f.code + "  " + f.subject);
    }

    let f = [];

    let clock = clock_snapshot();
    f.push(t_true(clock != () && clock.clock_contract_ok == true
            && clock.mission_epoch0_jd > 2460000.0
            && clock.mission_epoch0_jd < 2488000.0,
        "scene without an authored epoch did not select current computer time"));

    let invalid_controls = by_code(findings, "control-binding-unknown-intent");
    f.push(t_true(invalid_controls.len() == 1,
        "control-binding-unknown-intent fired " + invalid_controls.len() +
        " time(s), expected exactly 1"));
    if invalid_controls.len() == 1 {
        f.push(t_true(invalid_controls[0].subject == "/LintSelftest/InvalidControls/forwrad",
            "unknown control binding was reported at " + invalid_controls[0].subject));
    }

    let missing_units = by_code(findings, "stage-meters-per-unit-missing");
    f.push(t_true(missing_units.len() == 1,
        "stage-meters-per-unit-missing fired " + missing_units.len() +
        " time(s), expected exactly 1 for the intentionally incomplete stage metadata"));
    if missing_units.len() == 1 {
        f.push(t_true(missing_units[0].subject == "<stage>",
            "stage-meters-per-unit-missing named " + missing_units[0].subject +
            ", expected the stage"));
        f.push(t_true(missing_units[0].severity == "warning",
            "omitted metersPerUnit is severity " + missing_units[0].severity +
            ", expected warn because OpenUSD supplies a valid centimetre fallback"));
    }

    let missing_epoch = by_code(findings, "epoch-api-missing-time");
    f.push(t_true(missing_epoch.len() == 3,
        "epoch-api-missing-time fired " + missing_epoch.len() +
        " time(s), expected warnings for missing, zero, and misplaced root epochs"));
    if missing_epoch.len() == 3 {
        f.push(t_true(mentions(missing_epoch, "/LintSelftest/MissingEpoch"),
            "epoch-api-missing-time did not name the opt-in without an authored epoch"));
        f.push(t_true(mentions(missing_epoch, "/LintSelftest/ZeroEpoch"),
            "epoch-api-missing-time did not reject an explicitly authored zero epoch"));
        f.push(t_true(mentions(missing_epoch, "/LintSelftest/AuthoredEpoch"),
            "epoch-api-missing-time did not reject an epoch API outside the scene root"));
        for finding in missing_epoch {
            f.push(t_true(finding.severity == "warning",
                "epoch-api-missing-time is severity " + finding.severity +
                ", expected warn because runtime selects current computer time"));
        }
        f.push(t_true(missing_epoch[0].message.contains("lunco:time:epochJd"),
            "epoch-api-missing-time did not name the field to author"));
    }

    // The motor bug, by rule id and by subject.
    let nested = by_code(findings, "nested-body-no-joint");
    f.push(t_true(nested.len() == 1,
        "nested-body-no-joint fired " + nested.len() + " time(s), expected exactly 1 " +
        "(/LintSelftest/Vehicle/LooseMotor)"));
    if nested.len() == 1 {
        f.push(t_true(nested[0].subject == "/LintSelftest/Vehicle/LooseMotor",
            "nested-body-no-joint named " + nested[0].subject + ", expected the loose motor"));
        f.push(t_true(nested[0].severity == "error",
            "nested-body-no-joint is severity " + nested[0].severity + ", expected error — " +
            "a part that falls off the vehicle is not a warning"));
    }

    // A joint pointing at a prim that resolves to NO body — /LintSelftest/NotABody
    // hangs under nothing that is a body, so the joint really is dropped.
    let bad = by_code(findings, "joint-target-not-a-body");
    f.push(t_true(bad.len() == 1,
        "joint-target-not-a-body fired " + bad.len() + " time(s), expected exactly 1 " +
        "(/LintSelftest/BadJoint, whose target hangs under no body at all)"));

    // THE FALSE-POSITIVE GUARD, and the reason the rule reads "resolves to no
    // body" rather than "is not a body". A component names its OWN root Xform for
    // an endpoint because it cannot know the host it will be referenced onto;
    // UsdPhysics resolves that to the nearest ancestor body. MEASURED: the
    // stricter reading reported 73 shipped antennas, dishes and booms as silently
    // rigid.
    f.push(t_true(!mentions(findings, "/LintSelftest/MountHost/Mount/YawJoint"),
        "a finding names /LintSelftest/MountHost/Mount/YawJoint — it names a plain " +
        "Xform under a body, which resolves to that body. That is how every mounted " +
        "mechanism we ship attaches, and a rule that flags it flags all of them"));

    // A body that cannot touch anything. TWO are expected, and the second one is
    // the interesting one: the loose motor has no collider either, so it trips
    // this rule as well as `nested-body-no-joint`. Rules are independent
    // statements about the same stage, not a classification — the same prim
    // being wrong in two ways is two findings, and asserting "exactly one" here
    // would be asserting that rules suppress each other.
    let ghost = by_code(findings, "dynamic-body-no-collider");
    f.push(t_true(ghost.len() == 2,
        "dynamic-body-no-collider fired " + ghost.len() + " time(s), expected 2 " +
        "(/LintSelftest/Ghost and the collider-less loose motor)"));
    f.push(t_true(mentions(ghost, "/LintSelftest/Ghost"),
        "dynamic-body-no-collider never named /LintSelftest/Ghost — the one prim in " +
        "this scene that exists only to trip it"));

    let missing_collision_api = by_code(findings, "collision-enabled-without-api");
    f.push(t_true(missing_collision_api.len() == 1,
        "collision-enabled-without-api fired " + missing_collision_api.len() +
        " time(s), expected exactly 1 (/LintSelftest/MissingCollisionAPI)"));
    if missing_collision_api.len() == 1 {
        f.push(t_true(missing_collision_api[0].subject == "/LintSelftest/MissingCollisionAPI",
            "collision-enabled-without-api named " + missing_collision_api[0].subject +
            ", expected the ordinary geometry prim with no collision schema"));
        f.push(t_true(missing_collision_api[0].severity == "error",
            "collision-enabled-without-api is severity " + missing_collision_api[0].severity +
            ", expected error because the authored solid is ignored"));
        f.push(t_true(missing_collision_api[0].message.contains("PhysicsCollisionAPI"),
            "collision-enabled-without-api did not name the schema the author must apply"));
    }

    let vehicle_contract = by_code(findings, "vehicle-part-collision-contract");
    f.push(t_true(vehicle_contract.len() == 1,
        "vehicle-part-collision-contract fired " + vehicle_contract.len() +
        " time(s), expected exactly 1 (/LintSelftest/Vehicle/LooseMotor)"));
    if vehicle_contract.len() == 1 {
        f.push(t_true(vehicle_contract[0].subject == "/LintSelftest/Vehicle/LooseMotor",
            "vehicle-part-collision-contract named " + vehicle_contract[0].subject +
            ", expected the unannotated visible loose motor"));
        f.push(t_true(vehicle_contract[0].severity == "error",
            "vehicle-part-collision-contract is severity " + vehicle_contract[0].severity +
            ", expected error because an unowned vehicle part is silently dropped"));
        f.push(t_true(vehicle_contract[0].message.contains("PhysicsCollisionAPI"),
            "vehicle-part-collision-contract did not name the solid collision owner"));
    }

    let negative_stiffness = by_code(findings, "joint-drive-negative-stiffness");
    f.push(t_true(negative_stiffness.len() == 1,
        "joint-drive-negative-stiffness fired " + negative_stiffness.len() +
        " time(s), expected exactly 1 (/LintSelftest/Leg/Strut_NegativeStiffness)"));
    if negative_stiffness.len() == 1 {
        f.push(t_true(negative_stiffness[0].subject == "/LintSelftest/Leg/Strut_NegativeStiffness",
            "joint-drive-negative-stiffness named " + negative_stiffness[0].subject +
            ", expected the negative-stiffness drive"));
        f.push(t_true(negative_stiffness[0].severity == "error",
            "joint-drive-negative-stiffness is severity " + negative_stiffness[0].severity +
            ", expected error"));
        f.push(t_true(negative_stiffness[0].message.contains("injects energy"),
            "joint-drive-negative-stiffness did not explain its invalid physical law"));
    }

    let invalid_parameters = by_code(findings, "joint-drive-invalid-parameters");
    f.push(t_true(invalid_parameters.len() == 2,
        "joint-drive-invalid-parameters must identify exactly the negative force limit and infinite target"));
    for subject in ["/LintSelftest/Leg/Strut_NegativeForceLimit", "/LintSelftest/Leg/Strut_InvalidTarget"] {
        let found = false;
        for finding in invalid_parameters {
            if finding.subject == subject && finding.severity == "error" { found = true; }
        }
        f.push(t_true(found, "invalid drive parameters must fail visibly: " + subject));
    }

    let invalid_gear = by_code(findings, "invalid-gear-drive");
    f.push(t_true(invalid_gear.len() == 1,
        "invalid-gear-drive fired " + invalid_gear.len() +
        " time(s), expected exactly 1 (/LintSelftest/BadGear)"));
    if invalid_gear.len() == 1 {
        f.push(t_true(invalid_gear[0].subject == "/LintSelftest/BadGear",
            "invalid-gear-drive named " + invalid_gear[0].subject +
            ", expected the malformed gear drive"));
        f.push(t_true(invalid_gear[0].severity == "error",
            "invalid-gear-drive is severity " + invalid_gear[0].severity +
            ", expected error"));
    }

    // THE FALSE-POSITIVE GUARD. A jointed nested body is the normal wheel mount.
    f.push(t_true(!mentions(findings, "/LintSelftest/Vehicle/Wheel"),
        "a finding names /LintSelftest/Vehicle/Wheel — that is a correctly jointed " +
        "nested body, and a rule that fires on it fires on every rover we ship"));

    // The vehicle body itself is well-formed: collider on a child, mass authored.
    f.push(t_true(!mentions(findings, "/LintSelftest/Vehicle"),
        "a finding names /LintSelftest/Vehicle — its collider is on its Chassis child, " +
        "which is the compound-body shape every vehicle uses"));

    // An authored never-collide pair whose target does not exist. The rule is
    // ERROR, not warn: the author wrote down a protection they do not have, and
    // the runtime does not say so until 600 ticks in.
    let inert = by_code(findings, "filtered-pair-target-missing");
    f.push(t_true(inert.len() == 1,
        "filtered-pair-target-missing fired " + inert.len() + " time(s), expected " +
        "exactly 1 (/LintSelftest/Bumper, which filters against a prim that is not " +
        "on this stage)"));
    if inert.len() == 1 {
        f.push(t_true(inert[0].subject == "/LintSelftest/Bumper",
            "filtered-pair-target-missing named " + inert[0].subject +
            ", expected the bumper"));
    }

    let missing_telemetry_target = by_code(findings, "telemetry-target-required");
    f.push(t_true(missing_telemetry_target.len() == 1 &&
        missing_telemetry_target[0].subject == "/LintSelftest/BrokenTelemetry",
        "telemetry-target-required must name the targetless declaration exactly once"));

    let struts_below_feet = by_code(findings, "sprung-foot-not-lowest");
    f.push(t_true(struts_below_feet.len() == 2 &&
        mentions(struts_below_feet, "/LintSelftest/Leg/Strut_Spring") &&
        mentions(struts_below_feet, "/LintSelftest/Leg/Strut_NegativeStiffness"),
        "sprung-foot-not-lowest must inspect each authored driven strut against its foot"));

    // A collision group whose collection matches no prim, and whose
    // `filteredGroups` names a body instead of a group. Both are ERRORs: the
    // author wrote down protection they do not have, and nothing at runtime says
    // so — the parts just keep colliding.
    let ghost_group = by_code(findings, "collision-group-include-missing");
    f.push(t_true(ghost_group.len() == 1,
        "collision-group-include-missing fired " + ghost_group.len() + " time(s), " +
        "expected exactly 1 (/LintSelftest/GhostGroup groups a prim that is not " +
        "on this stage)"));

    let bad_filter = by_code(findings, "collision-group-filter-not-a-group");
    f.push(t_true(bad_filter.len() == 1,
        "collision-group-filter-not-a-group fired " + bad_filter.len() + " time(s), " +
        "expected exactly 1 (/LintSelftest/GhostGroup filters against a body)"));

    // ── THE PHANTOM WIRE, AND THE DECLARATION THAT IS NOT ONE ───────────────
    // `connector-requires-network-root` takes a `connectors:*.connect` that no
    // compiler network owns. Both halves are asserted, because the rule was
    // MEASURED reading the other way: keyed on the DECLARATION it reported 314
    // errors across the shipped tree — every motor of every rover — since
    // `components/mobility/motor.usda` declares its pin unconditionally and only
    // a composing rover's selected `power` variant wires it. None of those was fixable.
    let stranded = by_code(findings, "connector-requires-network-root");
    f.push(t_true(mentions(stranded, "/LintSelftest/StrandedMotor"),
        "connector-requires-network-root never named /LintSelftest/StrandedMotor, " +
        "which connects its pin while sitting in no network root — the wire reads " +
        "as authored in USD and no solver ever receives it"));
    f.push(t_true(!mentions(stranded, "/LintSelftest/StrandedBattery"),
        "connector-requires-network-root named /LintSelftest/StrandedBattery, which " +
        "only DECLARES a pin. A bare connector is an interface — the USD spelling of " +
        "Modelica's `Pin p` — and flagging it flags every catalogue part we ship"));
    f.push(t_true(!mentions(stranded, "/LintSelftest/OutsideBattery"),
        "connector-requires-network-root named /LintSelftest/OutsideBattery, another " +
        "bare declaration. It IS wrong — something inside a scope wires to it — but " +
        "that is dangling-network-connector's finding, said once, from the scope side"));

    // ── THE ELECTRICAL ISLAND REFERENCE RULES ───────────────────────────────
    // A LunCo electrical device carries one `Pin` and there is no `Ground`, so the
    // node potential is set by whichever member states `p.v`. Zero of them leaves
    // `v` free and the DAE structurally singular; two over-determine the node.
    // Both compile. Neither is reported by the solver as what it is — the first
    // surfaces as an unrelated member's current failing to solve, the second as an
    // island that publishes nothing — which is why they are lint rules at all, and
    // why they are asserted BY SUBJECT here.

    // THE FALSE-POSITIVE GUARD, and the one that matters most: one battery plus one
    // motor, connected, both collected — the shape of every shipped rover's
    // network root. A rule that cannot stay silent here fires on the fleet.
    f.push(t_true(!mentions(findings, "/LintSelftest/HealthyNetwork"),
        "a finding names /LintSelftest/HealthyNetwork — one voltage source and one " +
        "current-stating load is a CORRECT island, and a rule that flags it flags " +
        "every rover we ship"));
    f.push(t_true(!mentions(findings, "/LintSelftest/HealthyBattery"),
        "a finding names /LintSelftest/HealthyBattery, a correctly collected member"));
    f.push(t_true(!mentions(findings, "/LintSelftest/HealthyMotor"),
        "a finding names /LintSelftest/HealthyMotor, a correctly collected member"));

    // ── OPENUSD VALIDITY ────────────────────────────────────────────────────
    // One fault per rule, each a warning on the prim to repair. The per-rule
    // `*_lint` scenes hold the detailed cases and the clean controls.
    for expected in [
        ["inertia-principal-axes-unpaired", "/LintSelftest/MountHost/Mount/Head"],
        ["shape-under-shape", "/LintSelftest/NotABody"],
        ["kind-outside-model-hierarchy", "/LintSelftest/Leg"],
        ["lunco-property-undeclared", "/LintSelftest/Anchor"],
    ] {
        let found = false;
        for finding in by_code(findings, expected[0]) {
            if finding.subject == expected[1] && finding.severity == "warning" { found = true; }
        }
        f.push(t_true(found, expected[0] + " did not warn about " + expected[1]));
    }

    // This scene owns the lint contract only. The dynamic escape boundary has
    // its own production fixture (`escape_containment`), so a successful lint
    // assertion is the complete verdict here.
    let real = [];
    for check in f {
        if check != "" { real.push(check); }
    }
    if !real.is_empty() {
        for check in real { print("  FAIL: " + check); }
        print("TESTS_FAIL " + real.len() + "/" + f.len());
        print("LINT SELFTEST: FAIL");
        emit("LINT_SELFTEST", "FAIL");
        notify_kind("LINT SELFTEST: FAIL", "error");
        return;
    }
    print("TESTS_OK " + f.len());
    print("LINT SELFTEST: PASS");
    emit("LINT_SELFTEST", "PASS");
}
