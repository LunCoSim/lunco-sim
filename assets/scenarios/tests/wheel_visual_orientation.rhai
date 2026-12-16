// @timing presentation
// Drawn wheel orientation on the split simulation and window, as one windowed
// editor scene test.
//
// A physical wheel's rigid body carries the authored pose without the
// cylinder's geometry basis; the window mounts the generated mesh on a child
// that carries the basis. Every wheel the window draws must therefore spin
// about its axle: the drawn cylinder axis must be parallel to the line
// between the wheel and its partner on the other side of the chassis, at
// spawn and after the subject has driven.
//
// The negative case: the same check on the wheel body's own transform, the
// pose a mesh left on the body would draw, must fail for every wheel. It
// proves the check tells the drawn mesh from the body that carries it.
const TEST_KIND = "editor";

const VERDICT = "WHEEL_VISUAL_ORIENTATION";
const TIMEOUT_FRAMES = 7200;
const PARALLEL = 0.99;
const CROSSWISE = 0.5;
const SIDES = [["FL", "FR"], ["RL", "RR"]];

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["QueryUsdPrim", "ReadPresentationComponent"], required_inputs: [] }
}

// The scenario entity is the program prim itself or the owner of the
// program child whose source is this script.
fn is_orientation_program(path) {
    let record = query("QueryUsdPrim", #{ path: path, schemas: true, attrs: ["info:sourceAsset"] });
    record != () && record.ok != false && record.api_schemas != ()
        && record.api_schemas.contains("LunCoProgramAPI") && record.attrs != ()
        && record.attrs["info:sourceAsset"] != ()
        && record.attrs["info:sourceAsset"].to_string().contains("wheel_visual_orientation.rhai")
}

fn program_path(me) {
    let path = usd_path(me);
    if path == () { throw "the wheel orientation program has no USD path"; }
    if is_orientation_program(path) { return path; }
    let own = query("QueryUsdPrim", #{ path: path, children: true });
    if own == () || own.ok == false { throw `the program owner ${path} is unavailable`; }
    let programs = [];
    for child in own.children { if is_orientation_program(child) { programs.push(child); } }
    if programs.len() != 1 { throw `${path} must hold exactly one wheel orientation program`; }
    programs[0]
}

fn program_inputs(me) {
    let path = program_path(me);
    let record = query("QueryUsdPrim", #{ path: path, attrs: ["inputs:driveTime", "inputs:throttle"],
        rels: ["inputs:subjects"] });
    if record == () || record.ok == false || record.attrs == () || record.relationships == () {
        throw `cannot read the program inputs at ${path}`;
    }
    if record.attrs["inputs:driveTime"] == () || record.attrs["inputs:throttle"] == () {
        throw `${path} must author inputs:driveTime and inputs:throttle`;
    }
    let subjects = record.relationships["inputs:subjects"];
    if subjects == () || subjects.len() == 0 { throw `${path} names no inputs:subjects`; }
    #{ subjects: subjects, drive_time: record.attrs["inputs:driveTime"],
       throttle: record.attrs["inputs:throttle"] }
}

fn wheel_paths(rover) {
    let paths = [];
    for pair in SIDES {
        for side in pair { paths.push(`${rover}/Suspension_${side}/Wheel_${side}`); }
    }
    paths
}

// A serialized `GlobalTransform` is an affine of twelve numbers: the matrix
// columns, then the translation.
fn affine(value, path) {
    if type_of(value) != "array" || value.len() != 12 {
        throw `${path} has no drawn GlobalTransform: ${value}`;
    }
    #{ axis: unit([value[3], value[4], value[5]]), origin: [value[9], value[10], value[11]] }
}

fn unit(v) {
    let length = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if !(length > 0.0) { throw `degenerate axis ${v}`; }
    [v[0] / length, v[1] / length, v[2] / length]
}

fn alignment(axis, a, b) {
    let axle = unit([b[0] - a[0], b[1] - a[1], b[2] - a[2]]);
    (axis[0] * axle[0] + axis[1] * axle[1] + axis[2] * axle[2]).abs()
}

fn all_wheels(subjects) {
    let paths = [];
    for rover in subjects { paths += wheel_paths(rover); }
    paths
}

// The window serves these reads; a script on the simulation requests them
// and polls the answers.
fn request_reads(paths) {
    #{
        meshes: request_query("ReadPresentationComponent", #{ paths: paths, component: "Mesh3d" }),
        drawn: request_query("ReadPresentationComponent",
            #{ paths: paths, component: "GlobalTransform", drawn: true }),
        bodies: request_query("ReadPresentationComponent",
            #{ paths: paths, component: "GlobalTransform", drawn: false }),
    }
}

// `()` while a read is pending; otherwise each read's answer.
fn answers(reads) {
    let out = #{};
    for name in reads.keys() {
        let answer = query_answer(reads[name]);
        if answer.status == "pending" { return (); }
        out[name] = answer;
    }
    out
}

// The checks for every wheel, or `()` when the window has not yet mounted
// every wheel's mesh on its visual child.
fn wheel_checks(subjects, found, stage) {
    for name in found.keys() {
        if found[name].ok != true { return (); }
    }
    let paths = all_wheels(subjects);
    for path in paths { if found.meshes.data[path] != () { return (); } }
    let drawn = #{};
    let bodies = #{};
    for path in paths {
        drawn[path] = affine(found.drawn.data[path], path);
        bodies[path] = affine(found.bodies.data[path], path);
    }
    let checks = [];
    for rover in subjects {
        for pair in SIDES {
            for side in [0, 1] {
                let path = `${rover}/Suspension_${pair[side]}/Wheel_${pair[side]}`;
                let other = `${rover}/Suspension_${pair[1 - side]}/Wheel_${pair[1 - side]}`;
                let a = drawn[path].origin;
                let b = drawn[other].origin;
                let shown = alignment(drawn[path].axis, a, b);
                let carried = alignment(bodies[path].axis, a, b);
                checks.push(t_true(shown >= PARALLEL,
                    `${stage}: ${path} draws its cylinder along the axle (|cos| ${shown})`));
                checks.push(t_true(carried < CROSSWISE,
                    `${stage}: negative case, ${path}'s body transform is not drawn along the axle (|cos| ${carried})`));
            }
        }
    }
    checks
}

fn verdict(checks) {
    report_verdict(checks, "WHEEL VISUAL ORIENTATION", VERDICT);
}

fn on_start(me, ctx) {
    this.checks = [];
    this.waited = 0;
    this.reads = ();
    this.stage = "spawn";
    this.phase = "check";
    try {
        this.p = program_inputs(me);
    } catch (err) {
        this.phase = "done";
        verdict([err.to_string()]);
    }
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    this.waited += 1;
    if this.waited > TIMEOUT_FRAMES {
        this.phase = "done";
        this.checks.push(t_true(false,
            `the window did not mount every wheel's mesh on its visual child before the ${this.stage} check`));
        verdict(this.checks);
        return;
    }
    if this.phase == "driving" {
        for rover in this.p.subjects { drive(find_path(rover), this.p.throttle, 0.4); }
        if clock_snapshot().world_sim_s - this.driven_from < this.p.drive_time { return; }
        this.phase = "check";
        return;
    }
    // phase "check": request the window reads, then poll their answers.
    if this.reads == () {
        this.reads = request_reads(all_wheels(this.p.subjects));
        return;
    }
    let found = answers(this.reads);
    if found == () { return; }
    this.reads = ();
    let checks = wheel_checks(this.p.subjects, found, this.stage);
    if checks == () { return; }
    this.checks += checks;
    if this.stage == "spawn" {
        this.stage = "after driving";
        this.phase = "driving";
        this.driven_from = clock_snapshot().world_sim_s;
        return;
    }
    this.phase = "done";
    for rover in this.p.subjects { drive(find_path(rover), 0.0, 0.0); }
    verdict(this.checks);
}
