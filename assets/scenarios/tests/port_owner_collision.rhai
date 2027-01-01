// Production Rhai acceptance for duplicate runtime port ownership in the loaded-stage lint,
// and for a rigid body with a shape listing one `mass`.

fn by_code(findings, code) {
    let out = [];
    for finding in findings {
        if finding.code == code { out.push(finding); }
    }
    out
}

fn simulation_dependencies(me, ctx) {
    let collision = find_path("/PortOwnerCollision/CollisionCase");
    let clean = find_path("/PortOwnerCollision/CleanCase");
    let root = find_path("/PortOwnerCollision");
    #{ modelica_entities: [],
       entity_reads: [collision, clean, root],
       entity_writes: [],
       query_reads: ["GetDiagnostics", "QueryPhysicsState", "ReadPorts"],
       required_inputs: [] }
}

fn input_port_value(target, name) {
    let ports = query("ReadPorts", #{ api_id: target, port_names: [name], direction: "in" });
    if ports == () || ports.ports == () { return (); }
    ports.ports[0].value
}

fn finish_test(me, failures) {
    if me.done { return; }
    me.done = true;
    report_verdict(failures, "PORT OWNER COLLISION", "PORT_OWNER_COLLISION");
}

fn on_start(me, ctx) {
    this.done = false;
    this.elapsed = 0.0;
    this.phase = "owners";
    this.collision = find_path("/PortOwnerCollision/CollisionCase");
    this.lint_revision_before = ();
    this.waiting_for = "Modelica and Avian port owners";
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.elapsed += dt();
    if this.elapsed > 15.0 {
        finish_test(this, ["timed out waiting for " + this.waiting_for]);
        return;
    }

    if this.phase == "owners" {
        if this.collision < 0 { return; }
        let state = query("QueryPhysicsState", #{ id: this.collision });
        let mass = input_port_value(this.collision, "mass");
        if state == () || state.ok == false
            || state.authored_mass_kg != 10.0 || mass != 10.0 {
            return;
        }

        let previous = query("GetDiagnostics", #{ scope: "loaded_stages" });
        this.lint_revision_before = if previous == () || previous.revision == () {
            ()
        } else {
            previous.revision
        };
        let requested = cmd("RunLint", #{ scope: "loaded_stages" });
        if requested == () || requested.ok != true {
            finish_test(this, ["RunLint rejected the loaded-stage collision check"]);
            return;
        }
        this.phase = "lint";
        this.waiting_for = "the completed loaded-stage lint revision requested by this test";
        return;
    }

    if this.phase == "lint" {
        let report = query("GetDiagnostics", #{ scope: "loaded_stages" });
        if report == () || report.available != true || report.complete != true {
            return;
        }
        if this.lint_revision_before != () && report.revision == this.lint_revision_before {
            return;
        }

        let collisions = by_code(report.diagnostics, "port-owner-collision");
        let failures = [];
        failures.push(t_true(port(find_path("/PortOwnerCollision"), "piloted") == (),
            "a non-input scene root must not expose a fabricated piloted sample"));
        // The body's 10 kg are authored; its cube alone would weigh something else.
        let clean = find_path("/PortOwnerCollision/CleanCase");
        let masses = query("ListPorts", #{ api_id: clean }).ports
            .filter(|port| port.name == "mass").map(|port| port.value);
        failures.push(t_true(masses == [10.0],
            "a rigid body with a shape must list one `mass`, its own 10 kg, got " + masses.to_string()));
        let part = query("QueryPhysicsState", #{ id: clean, fields: ["mass_kg", "wheel_contacts"] });
        failures.push(t_true(part.len() == 2 && part.mass_kg == 10.0 && part.wheel_contacts == [],
            "QueryPhysicsState must answer with the named fields only, got " + part));
        failures.push(t_true(query("QueryPhysicsState", #{ id: clean, fields: ["no_such_field"] }).ok == false,
            "QueryPhysicsState must refuse a field it does not have"));
        let read = port_map(clean, ["mass", "velocity_x"]);
        failures.push(t_true(read.len() == 2 && read.mass == 10.0 && read.velocity_x == port(clean, "velocity_x"),
            "port_map must read each name as port does, got " + read));
        failures.push(t_true(port_map(clean, ["mass", "no_such_port"]).is_empty(),
            "port_map must be empty when one name is no port"));
        failures.push(t_true(port_map((), ["mass"]).is_empty() && port_map(-1, ["mass"]).is_empty(),
            "port_map must be empty without an entity"));
        failures.push(t_true(port_map(me, ["mass"]).is_empty(),
            "port_map must be empty for an entity this scenario does not declare"));
        failures.push(t_true(collisions.len() == 1,
            "expected one port-owner-collision finding, got " + collisions.len()));
        failures.push(t_true(report.ok == false && to_int(report.errors) > 0,
            "duplicate runtime port ownership did not fail the loaded-stage lint report"));
        if collisions.len() == 1 {
            let finding = collisions[0];
            failures.push(t_true(finding.subject == "/PortOwnerCollision/CollisionCase",
                "collision subject was " + finding.subject));
            failures.push(t_true(finding.severity == "error",
                "collision severity was " + finding.severity + ", expected error"));
            failures.push(t_true(finding.message.contains("PORT_OWNER_COLLISION: `mass` has 2 input owners"),
                "collision message did not describe the duplicate input owners"));
            failures.push(t_true(finding.message.contains("winner: ")
                && finding.message.contains("Co-simulation participant at"),
                "collision message did not identify the Modelica owner"));
            failures.push(t_true(finding.message.contains("Avian rigid body"),
                "collision message did not identify the rigid-body owner"));
            failures.push(t_true(finding.message.contains("/PortOwnerCollision/CollisionCase.inputs:mass"),
                "collision message did not include the Modelica property path"));
            failures.push(t_true(finding.message.contains("/PortOwnerCollision/CollisionCase.inputs/outputs:mass"),
                "collision message did not include the Avian property path"));
            failures.push(t_true(finding.message.contains("registry precedence 1")
                && finding.message.contains("registry precedence 2"),
                "collision message did not expose registry precedence"));
            failures.push(t_true(finding.message.contains("writes may be routed to the winner"),
                "collision message did not explain the input routing consequence"));
        }

        finish_test(this, failures);
    }
}

fn on_stop(me, ctx) {
    if !this.done {
        finish_test(this, ["scene stopped while waiting for " + this.waiting_for]);
    }
}
