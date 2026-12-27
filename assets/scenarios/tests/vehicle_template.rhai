import "lunco://scripting/tools/assembly_edit" as assembly_edit;
import "lunco://scripting/tools/vehicle_template" as vehicle_template;

// A rover from four numbers: wheel count, track, wheelbase and mass.
//
// The test places a four-wheel and a six-wheel template on level ground, fits
// both, and reads the result from the running scene: the live bodies have the
// asked mass, the wheels stand at the asked track and wheelbase, and the rovers
// come to rest on their wheels, level and parked.
//
// Negative cases: a wheel count without running gear, a missing number, a track
// the template cannot take, a mass below that of the parts and a missing
// measured mass are refused with a reason, and a refused plan has no operations.
const TEST_KIND = "headless";
const ROOT = "/World";
const REST_S = 12.0;
const TIMEOUT_S = 60.0;

fn rovers() {
    [#{ name: "Four", position: [-6.0, 1.3, 0.0], spec: #{ wheel_count: 4, track_m: 2.4, wheelbase_m: 3.0, mass_kg: 1200.0 } },
     #{ name: "Six", position: [6.0, 1.3, 0.0], spec: #{ wheel_count: 6, track_m: 1.8, wheelbase_m: 4.4, mass_kg: 1500 } }]
}

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["ListOpenDocuments", "QueryUsdPrim", "QueryPhysicsState", "GetReadiness"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.checks = [];
    this.request = ();
    this.enter("place");
}

fn check(ok, what) { this.checks.push(t_true(ok, what)); }

fn enter(phase) { this.phase = phase; this.since = clock_snapshot().fixed_elapsed_s; }

fn finish() {
    this.phase = "done";
    report_verdict(this.checks, "VEHICLE TEMPLATE", "VEHICLE_TEMPLATE");
}

fn refused(plan, reason) {
    this.check(plan.ok == false && plan.ops.is_empty() && plan.error.contains(reason), "refused for \"" + reason + "\": " + plan.error);
}

// `base` with one value replaced.
fn but(base, name, value) { let spec = base; spec[name] = value; spec }

fn mass_of(path) {
    let id = find_path(path);
    if id < 0 { return (); }
    track_entity_read(id);
    query("QueryPhysicsState", #{ id: id }).mass_kg
}

fn place() {
    let good = rovers()[0].spec;
    for wrong in [[but(good, "wheel_count", 5), "wheel_count"], [but(good, "track_m", ()), "track_m"], [but(good, "wheelbase_m", -1.0), "wheelbase_m"], [but(good, "mass_kg", "heavy"), "mass_kg"]] {
        this.refused(vehicle_template::instance_plan(this.doc, "@root@", ROOT, "Wrong", (), wrong[0]), wrong[1]);
    }
    let ops = [];
    for rover in rovers() {
        let plan = vehicle_template::instance_plan(this.doc, "@root@", ROOT, rover.name, rover.position, rover.spec);
        this.check(plan.ok, rover.name + " gets a plan: " + plan.error);
        ops += plan.ops;
    }
    this.request = assembly_edit::batch(this.doc, "Place vehicle templates", ops, ());
}

fn fit() {
    let ops = [];
    let generation = ();
    for rover in rovers() {
        let path = ROOT + "/" + rover.name;
        let mass = mass_of(path);
        let plan = vehicle_template::fit_plan(this.doc, "@root@", path, rover.spec, mass);
        this.check(plan.ok && plan.wheels.len() == rover.spec.wheel_count, rover.name + " can be fitted from " + mass + " kg: " + plan.error);
        ops += plan.ops;
        generation = plan.generation;
    }
    let path = ROOT + "/Four";
    let good = rovers()[0].spec;
    this.refused(vehicle_template::fit_plan(this.doc, "@root@", path, but(good, "track_m", 9.0), 1000.0), "track_m 9.0 m does not suit");
    this.refused(vehicle_template::fit_plan(this.doc, "@root@", path, but(good, "mass_kg", 50.0), 1000.0), "is not enough");
    this.refused(vehicle_template::fit_plan(this.doc, "@root@", path, good, ()), "measured_mass_kg");
    this.refused(vehicle_template::fit_plan(this.doc, "@root@", path, but(good, "wheel_count", 6), 1000.0), "has 4 wheels, not 6");
    if generation == () { this.finish(); return; }
    this.request = assembly_edit::batch(this.doc, "Fit vehicle templates", ops, generation);
}

// Track and wheelbase of the wheels as they stand in the world.
fn stance(rover) {
    let path = ROOT + "/" + rover.name;
    let names = if rover.spec.wheel_count == 4 {
        ["FL", "FR", "RL", "RR"].map(|corner| "/Suspension_" + corner + "/Wheel_" + corner)
    } else {
        ["L0", "L1", "L2", "R0", "R1", "R2"].map(|station| "/Wheel_" + station)
    };
    let x = [];
    let z = [];
    for name in names {
        let id = find_path(path + name);
        if id < 0 { throw path + name + " is not in the scene"; }
        track_entity_read(id);
        let at = world_pos3(id);
        x.push(at.x);
        z.push(at.z);
    }
    x.sort();
    z.sort();
    [x[x.len() - 1] - x[0], z[z.len() - 1] - z[0]]
}

fn judge() {
    for rover in rovers() {
        let id = find_path(ROOT + "/" + rover.name);
        track_entity_read(id);
        let state = query("QueryPhysicsState", #{ id: id });
        let wanted = rover.spec.mass_kg.to_float();
        this.check(abs(state.mass_kg - wanted) < 0.5, rover.name + " has the asked mass: " + state.mass_kg + " kg");
        let stands = stance(rover);
        this.check(abs(stands[0] - rover.spec.track_m) < 0.01 && abs(stands[1] - rover.spec.wheelbase_m) < 0.01,
            rover.name + " has the asked track and wheelbase: " + stands);
        let up = qrot(world_rotation_quat(id), vec3(0.0, 1.0, 0.0)).y;
        let at = world_pos3(id);
        let speed = vlen(state.linear_velocity_mps);
        print("VEHICLE_TEMPLATE " + rover.name + " at " + vec3_array(at) + ", speed " + speed + " m/s, asleep " + state.sleeping + ", up " + up);
        // A sleeping body keeps the speed at which it fell asleep and stays put.
        this.check(up > 0.999 && (state.sleeping || speed < 0.02), rover.name + " rests level: up " + up + ", " + speed + " m/s");
        this.check(at.y > 0.6 && at.y < 1.3 && abs(at.x - rover.position[0]) < 0.05 && abs(at.z) < 0.05,
            rover.name + " stands on its wheels where it was placed: " + vec3_array(at));
    }
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    let waited = clock_snapshot().fixed_elapsed_s - this.since;
    if waited > TIMEOUT_S { this.check(false, "timed out in phase " + this.phase); this.finish(); return; }
    if this.request != () {
        let result = if this.request.status == "pending" { command_result(this.request.id) } else { this.request };
        if result.status == "pending" { return; }
        this.request = ();
        if result.ok != true { this.check(false, "the plan was not applied: " + result); this.finish(); }
        return;
    }
    if this.phase == "place" {
        this.doc = ();
        for document in query("ListOpenDocuments").open_documents {
            if document.kind == "usd" && document.active { this.doc = document.doc_id; }
        }
        if this.doc == () { return; }
        this.place();
        this.enter("fit");
        return;
    }
    if query("GetReadiness").ready != true { return; }
    if this.phase == "fit" {
        for rover in rovers() { if mass_of(ROOT + "/" + rover.name) == () { return; } }
        this.enter("rest");
        this.fit();
        return;
    }
    if waited < REST_S { return; }
    this.judge();
    this.finish();
}
