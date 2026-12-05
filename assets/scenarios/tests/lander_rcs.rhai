// ── Production lander RCS mount and wrench test ─────────────────────────────
//
// This test owns the authored arrangement contract. Rust still owns USD
// decoding, body-frame conversion, and Avian force application; Rhai checks
// what the composed asset exposes and what the production projection emitted.

const ROOT = "/LanderRcsTest/Lander";
const ACTUATION = ROOT + "/AttitudeActuation";
const EPS = 0.0001;

fn close_vec(actual, expected, tolerance) {
    if actual == () || expected == () || actual.len() != expected.len() {
        return false;
    }
    for i in 0..actual.len() {
        if (actual[i] - expected[i]).abs() > tolerance {
            return false;
        }
    }
    true
}

fn has_schema(record, schema) {
    if record == () || record.ok == false || record.api_schemas == () { return false; }
    for value in record.api_schemas {
        if value == schema { return true; }
    }
    false
}

fn mount_checks(path, position, rotation, direction) {
    let record = query("QueryUsdPrim", #{
        path: path,
        schemas: true,
        attrs: [
            "xformOp:translate",
            "xformOp:rotateXYZ",
            "lunco:forceActuator:direction",
        ],
    });
    if record == () || record.ok == false || record.attrs == () {
        return #{ force_schema: false, geometry: false };
    }
    #{
        force_schema: has_schema(record, "LunCoForceActuatorAPI"),
        geometry: close_vec(record.attrs["xformOp:translate"], position, EPS)
            && close_vec(record.attrs["xformOp:rotateXYZ"], rotation, EPS)
            && close_vec(record.attrs["lunco:forceActuator:direction"], direction, EPS),
    }
}

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["GeneratedModelicaSource"], required_inputs: [] }
}

// Rows of the generated `wrench_matrix` (Fx, Fy, Fz, Tx, Ty, Tz), one column
// per actuator, or () when the generated source does not carry it.
fn wrench_rows(source) {
    let start = source.index_of("wrench_matrix = [");
    if start < 0 { return (); }
    let body = source.sub_string(start + 17);
    let end = body.index_of("]");
    if end < 0 { return (); }
    let rows = [];
    for row in body.sub_string(0, end).split(";") {
        let values = [];
        for item in row.split(",") { let text = item; text.trim(); values.push(parse_float(text)); }
        rows.push(values);
    }
    rows
}

// Expected entries by row: [row, first column, values]. The vertical pods are
// columns 0..7 and the yaw pods are columns 8..11.
const WRENCH_EXPECTED = [
    [1, 0, [1250.0, -1250.0, -1250.0, 1250.0, 1250.0, -1250.0, 1250.0, -1250.0, 0.0, 0.0, 0.0, 0.0]],
    [2, 8, [-1250.0, 1250.0, -1250.0, 1250.0]],
    [3, 0, [-2250.0, -2250.0, 2250.0, 2250.0, -2250.0, 2250.0, 2250.0, -2250.0]],
    [4, 8, [-2250.0, -2250.0, 2250.0, 2250.0]],
    [5, 0, [2250.0, -2250.0, 2250.0, -2250.0, -2250.0, -2250.0, 2250.0, 2250.0]],
];
// Force and torque entries are kN-scale; this absorbs float authoring of the
// pod poses without admitting a wrong sign or arm.
const WRENCH_TOLERANCE = 0.01;

fn wrench_matches(rows) {
    if rows == () || rows.len() != 6 { return false; }
    for expected in WRENCH_EXPECTED {
        let row = rows[expected[0]];
        let first = expected[1];
        let values = expected[2];
        if row.len() != 12 { return false; }
        for i in 0..values.len() {
            if (row[first + i] - values[i]).abs() > WRENCH_TOLERANCE { return false; }
        }
    }
    true
}

fn on_start(me, ctx) {
    this.elapsed = 0.0;
    this.done = false;
    this.mounts = [
        ["RcsPitchPos", [-1.8, 0.65, 1.8], [0.0, 0.0, 0.0], [0.0, -1.0, 0.0]],
        ["RcsPitchNeg", [1.8, 0.65, 1.8], [180.0, 0.0, 0.0], [0.0, -1.0, 0.0]],
        ["RcsRollPos", [1.8, 0.65, -1.8], [180.0, 0.0, 0.0], [0.0, -1.0, 0.0]],
        ["RcsRollNeg", [-1.8, 0.65, 1.8], [180.0, 0.0, 0.0], [0.0, -1.0, 0.0]],
        ["RcsYawPos", [1.8, 0.65, -1.8], [90.0, 0.0, 0.0], [0.0, -1.0, 0.0]],
        ["RcsYawNeg", [-1.8, 0.65, 1.8], [90.0, 0.0, 0.0], [0.0, -1.0, 0.0]],
        ["RcsPitchPosB", [-1.8, 0.65, -1.8], [180.0, 0.0, 0.0], [0.0, -1.0, 0.0]],
        ["RcsPitchNegB", [1.8, 0.65, -1.8], [0.0, 0.0, 0.0], [0.0, -1.0, 0.0]],
        ["RcsRollPosB", [-1.8, 0.65, -1.8], [0.0, 0.0, 0.0], [0.0, -1.0, 0.0]],
        ["RcsRollNegB", [1.8, 0.65, 1.8], [0.0, 0.0, 0.0], [0.0, -1.0, 0.0]],
        ["RcsYawPosB", [-1.8, 0.65, -1.8], [-90.0, 0.0, 0.0], [0.0, -1.0, 0.0]],
        ["RcsYawNegB", [1.8, 0.65, 1.8], [-90.0, 0.0, 0.0], [0.0, -1.0, 0.0]],
    ];
    this.quads = [
        ["RcsQuadPXPZ", [1.8, 0.65, 1.8]],
        ["RcsQuadNXPZ", [-1.8, 0.65, 1.8]],
        ["RcsQuadPXNZ", [1.8, 0.65, -1.8]],
        ["RcsQuadNXNZ", [-1.8, 0.65, -1.8]],
    ];
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.elapsed += dt();

    // The source is published only after the USD projection has admitted the
    // composed collection. Keep waiting for that authoritative artifact rather
    // than declaring a static-only pass.
    let generated = query("GeneratedModelicaSource", #{ network_root: ACTUATION });
    if generated == () || generated.networks == () || generated.networks.len() != 1
        || generated.networks[0].source == () {
        if this.elapsed > 30.0 {
            this.done = true;
            report_verdict(["the production RCS allocator source was not published"],
                           "LANDER RCS", "LANDER_RCS");
        }
        return;
    }

    let failures = [];
    let actuation_record = query("QueryUsdPrim", #{ path: ACTUATION, schemas: true });
    failures.push(t_true(has_schema(actuation_record, "CollectionAPI:components"),
        "the composed RCS root lost its standard component collection schema"));
    for spec in this.mounts {
        let path = ROOT + "/" + spec[0];
        let checks = mount_checks(path, spec[1], spec[2], spec[3]);
        failures.push(t_true(checks.force_schema,
                             path + " lost its composed LunCoForceActuatorAPI role"));
        failures.push(t_true(checks.geometry,
                             path + " has an unexpected authored mount or force direction"));
    }
    for spec in this.quads {
        let path = ROOT + "/" + spec[0];
        let record = query("QueryUsdPrim", #{ path: path, attrs: ["xformOp:translate"] });
        let ok = record != () && record.ok != false && record.attrs != ()
            && close_vec(record.attrs["xformOp:translate"], spec[1], EPS);
        failures.push(t_true(ok, path + " is not seated at its diagonal hardpoint"));
    }

    // The diagonal corner layout is a physical four-pod arrangement, not a
    // visual remap. Its vertical force pairs cancel translation while their
    // separated moment arms produce pitch/roll; its horizontal yaw pairs cancel
    // translation and produce yaw. This pins the generated geometry/torque
    // matrix, not just the source attributes; the authored pose checks provide
    // the per-prim diagnostics.
    let diagonal_wrench = wrench_matches(wrench_rows(generated.networks[0].source));
    failures.push(t_true(diagonal_wrench,
                         "generated wrench does not match the diagonal pod layout"));

    this.done = true;
    report_verdict(failures, "LANDER RCS", "LANDER_RCS");
}

fn on_stop(me, ctx) {
    if !this.done {
        this.done = true;
        report_verdict(["RCS arrangement test stopped before the production source was observed"],
                       "LANDER RCS", "LANDER_RCS");
    }
}
