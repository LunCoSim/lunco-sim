// @timing presentation
// The parts authored under a rover wheel move with it in the window, as one
// windowed editor scene test.
//
// Every built-in rover drives in a curve. Between two moments of the drive the
// tread and the hub cover must keep their place on the drawn tire: the same
// relative rotation and the same offset. A suspension part must not roll: its
// long axis stays along the axis of the wheel mount. On a raycast wheel the
// piston must also rise with the tire. The subjects are the raycast and the
// physical drivetrain of the four-wheel rovers, and the six-wheel rovers.
//
// The negative case: the same check of the tread against the wheel's mount,
// which steers and does not roll, must fail on every raycast wheel. It proves
// that the tires turned and that the check sees a tread that stays behind.
const TEST_KIND = "editor";

const VERDICT = "WHEEL_PARTS";

fn four(rover, raycast) {
    let wheels = [];
    for corner in ["FL", "FR", "RL", "RR"] {
        wheels.push(#{ path: `/WheelParts/${rover}/Suspension_${corner}/Wheel_${corner}`, raycast: raycast });
    }
    wheels
}

fn six(rover) {
    let wheels = [];
    for name in ["L0", "L1", "L2", "R0", "R1", "R2"] {
        wheels.push(#{ path: `/WheelParts/${rover}/Wheel_${name}`, raycast: true });
    }
    wheels
}

fn rovers() {
    ["Skid", "Ackermann", "SixWheel", "Independent", "Rocker", "PhysicalSkid", "PhysicalAckermann"]
}

fn wheels() {
    let all = four("Skid", true) + four("Ackermann", true) + six("SixWheel") + six("Independent")
        + four("PhysicalSkid", false) + four("PhysicalAckermann", false);
    for leg in [["RockerL", "Wheel_FL"], ["RockerR", "Wheel_FR"], ["BogieL", "Wheel_ML"],
            ["BogieL", "Wheel_RL"], ["BogieR", "Wheel_MR"], ["BogieR", "Wheel_RR"]] {
        all.push(#{ path: `/WheelParts/Rocker/${leg[0]}/${leg[1]}`, raycast: true });
    }
    all
}

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["QueryUsdPrim", "ReadExposures", "ReadPresentationComponent"], required_inputs: [] }
}

fn dot(a, b) { a[0] * b[0] + a[1] * b[1] + a[2] * b[2] }

// A serialized `GlobalTransform`, twelve numbers, as unit axes and an origin.
fn frame(value) {
    let axes = [];
    for c in 0..3 {
        let v = [value[3 * c], value[3 * c + 1], value[3 * c + 2]];
        let length = dot(v, v).sqrt();
        if !(length > 0.0) { throw `degenerate transform ${value}`; }
        axes.push([v[0] / length, v[1] / length, v[2] / length]);
    }
    #{ axes: axes, origin: [value[9], value[10], value[11]] }
}

// `part` in the frame of `base`: nine rotation entries, then the offset.
fn relative(base, part) {
    let out = [];
    for a in base.axes { for b in part.axes { out.push(dot(a, b)); } }
    let offset = [part.origin[0] - base.origin[0], part.origin[1] - base.origin[1],
        part.origin[2] - base.origin[2]];
    for a in base.axes { out.push(dot(a, offset)); }
    out
}

fn difference(a, b) {
    let largest = 0.0;
    for i in 0..a.len() {
        let d = (a[i] - b[i]).abs();
        if d > largest { largest = d; }
    }
    largest
}

// Under a wheel. The drum is the drawn tire.
const TIRE = "Render/Drum";
const TREAD = "Render/Tread";

fn hub_parts() { ["Render/Tread", "Render/Hub"] }

fn request() {
    let mounts = [];
    let tires = [];
    let parts = [];
    let struts = [];
    for wheel in wheels() {
        mounts.push(wheel.path);
        tires.push(`${wheel.path}/${TIRE}`);
        for part in hub_parts() { parts.push(`${wheel.path}/${part}`); }
        for part in ["SuspensionCasing", "SuspensionPiston", "SuspensionSpring"] {
            struts.push(`${wheel.path}/${part}`);
        }
    }
    let read = |paths| request_query("ReadPresentationComponent",
        #{ paths: paths, component: "GlobalTransform" });
    #{ tires: read.call(tires), mounts: read.call(mounts),
       parts: read.call(parts), struts: read.call(struts) }
}

// The frames of one moment, or `()` while a read is pending.
fn sample(reads) {
    let out = #{};
    for name in reads.keys() {
        let found = query_answer(reads[name]);
        if found.status == "pending" { return (); }
        if found.ok != true { throw `the window did not answer ${name}: ${found.error}`; }
        let frames = #{};
        for path in found.data.keys() {
            if found.data[path] == () { throw `${path} is not drawn`; }
            frames[path] = frame(found.data[path]);
        }
        out[name] = frames;
    }
    out
}

fn moved_checks(first, second) {
    let checks = [];
    for wheel in wheels() {
        let path = wheel.path;
        for name in hub_parts() {
            let part = `${path}/${name}`;
            let slip = difference(relative(first.tires[`${path}/${TIRE}`], first.parts[part]),
                relative(second.tires[`${path}/${TIRE}`], second.parts[part]));
            checks.push(t_true(slip < 0.01, `${part} keeps its place on the tire (moved ${slip})`));
        }
        if wheel.raycast {
            let tread = `${path}/${TREAD}`;
            let left = difference(relative(first.mounts[path], first.parts[tread]),
                relative(second.mounts[path], second.parts[tread]));
            checks.push(t_true(left > 0.1,
                `negative case, ${tread} turns against the wheel mount (moved ${left})`));
        }
    }
    checks
}

fn strut_checks(now) {
    let checks = [];
    for wheel in wheels() {
        if !wheel.raycast { continue; }
        let path = wheel.path;
        for name in ["SuspensionCasing", "SuspensionPiston", "SuspensionSpring"] {
            let part = `${path}/${name}`;
            let along = dot(now.struts[part].axes[1], now.mounts[path].axes[1]);
            checks.push(t_true(along > 0.999, `${part} does not roll (cos ${along})`));
        }
        let mount = now.mounts[path];
        let rise = |of| relative(mount, of)[10];
        let hub = rise.call(now.tires[`${path}/${TIRE}`]);
        let tread = rise.call(now.parts[`${path}/${TREAD}`]);
        checks.push(t_true((hub - tread).abs() < 0.001,
            `${path}: the tread is at the height of the tire (${tread}, ${hub})`));
        let piston = `${path}/SuspensionPiston`;
        let rest = query("QueryUsdPrim", #{ path: piston, attrs: ["xformOp:translate"] })
            .attrs["xformOp:translate"][1];
        let shown = rise.call(now.struts[piston]) - rest;
        checks.push(t_true((hub - shown).abs() < 0.001,
            `${piston} rises with the tire (${shown}, ${hub})`));
    }
    checks
}

fn on_start(me, ctx) {
    this.checks = [];
    this.samples = [];
    this.reads = ();
    this.from = ();
    this.done = false;
}

fn on_tick(me, ctx) {
    if this.done { return; }
    if this.window_overdue(5400) {
        this.done = true;
        this.checks.push(t_true(false, `timed out after ${this.samples.len()} samples`));
        report_verdict(this.checks, "WHEEL PARTS", VERDICT);
        return;
    }
    let now = clock_snapshot().admitted_sim_elapsed_s;
    if this.from == () { this.from = now; }
    if this.reads == () {
        // Settle on the wheels, then drive in a curve.
        if now - this.from < 3.0 { return; }
        for rover in rovers() { drive(find_path(`/WheelParts/${rover}`), 0.4, 0.3); }
        if now - this.from < 5.0 + 0.7 * this.samples.len() { return; }
        this.reads = request();
        return;
    }
    let found = sample(this.reads);
    if found == () { return; }
    this.reads = ();
    this.samples.push(found);
    if this.samples.len() < 2 { return; }
    this.done = true;
    this.checks += moved_checks(this.samples[0], this.samples[1]);
    this.checks += strut_checks(this.samples[1]);
    report_verdict(this.checks, "WHEEL PARTS", VERDICT);
}
