// Check the authored rest pose. AABB contact is a gap screen, separate from
// the hinge targets and the dynamic drive tests.
const STD = "/RoverInspection/Standard";
const SKID = "/RoverInspection/Skid";

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["QueryUsdPrim", "QueryUsdPrims"], required_inputs: [] }
}

fn adjacent(a, b) {
    for i in 0..3 {
        if a.min[i] > b.max[i] + 0.001 || b.min[i] > a.max[i] + 0.001 {
            return false;
        }
    }
    true
}

fn check_chain(paths, expect_contact) {
    let batch = query("QueryUsdPrims", #{ paths: paths, attrs: [],
        position: false, geometry_bounds: true });
    if batch == () || batch.records == () || batch.records.len() != paths.len() {
        return "Missing geometry for " + paths;
    }
    let previous = ();
    for (path, i) in paths {
        let record = batch.records[i];
        let bounds = record.geometry_bounds;
        if record.path != path || bounds == () {
            return "Missing bounds for " + path;
        }
        if i > 0 && adjacent(previous, bounds) != expect_contact {
            return "Unexpected contact state between " + paths[i-1] + " and " + path;
        }
        previous = bounds;
    }
    ""
}

fn check_hinge(path, parent, child) {
    let joint = query("QueryUsdPrim", #{ path: path, attrs: ["physics:axis"],
        rels: ["physics:body0", "physics:body1"] });
    t_true(joint != () && joint.type_name == "PhysicsRevoluteJoint"
        && joint.attrs["physics:axis"] == "X"
        && joint.relationships["physics:body0"] == [parent]
        && joint.relationships["physics:body1"] == [child],
        "Incorrect hinge axis or bodies on " + path)
}

fn on_start(me, ctx) {
    this.done = false;
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.done = true;
    let checks = [];
    let diff = query("QueryUsdPrim", #{ path: STD + "/Differential",
        attrs: ["physxGearJoint:gearRatio"],
        rels: ["physxGearJoint:hinge0", "physxGearJoint:hinge1"] });
    checks.push(t_true(diff != () && diff.type_name == "PhysxPhysicsGearJoint"
        && diff.attrs["physxGearJoint:gearRatio"] == -1.0
        && diff.relationships["physxGearJoint:hinge0"] == [STD + "/HingeL"]
        && diff.relationships["physxGearJoint:hinge1"] == [STD + "/HingeR"],
        "Differential must couple opposite rocker hinges"));
    checks.push(check_chain([STD + "/Body", STD + "/Mast", STD + "/TiltBearing",
        STD + "/CameraHead"], true));
    checks.push(check_chain([STD + "/Body", STD + "/Antenna/Mast"], true));
    checks.push(check_chain([STD + "/Body", STD + "/WifiRadio/RadioHousing"], true));
    checks.push(check_chain([SKID + "/Chassis", SKID + "/WifiRadio/Pedestal/Post",
        SKID + "/WifiRadio/RadioHousing"], true));
    for side in ["L", "R"] {
        let rocker = STD + "/Rocker" + side;
        let bogie = STD + "/Bogie" + side;
        checks.push(check_hinge(STD + "/Hinge" + side, STD, rocker));
        checks.push(check_hinge(STD + "/BogieHinge" + side, rocker, bogie));
        checks.push(check_chain([STD + "/Body", STD + "/LampMount_" + side,
            STD + "/Headlight_" + side + "/Casing"], true));
        checks.push(check_chain([STD + "/Body", STD + "/RockerBearing" + side,
            rocker + "/RockerPivotHub", rocker + "/RearLink", bogie + "/JointCover",
            bogie + "/Pivot/Flange"], true));
        checks.push(check_chain([rocker + "/RockerPivotHub", rocker + "/Pivot/Flange"], true));
        for row in ["F", "M", "R"] {
            let id = row + side;
            let arm = if row == "F" { rocker } else { bogie };
            let pivot = if row == "F" { "/RockerPivotHub" } else { "/JointCover" };
            let link = if row == "R" { "/RearLink" } else { "/FrontLink" };
            let axle = switch row { "F" => "/Axle", "M" => "/MiddleAxle", _ => "/RearAxle" };
            let bearing = arm + if row == "F" { "/FrontAxleBearing" } else { axle + "Bearing" };
            checks.push(check_chain([arm + pivot, arm + link, bearing,
                arm + axle, arm + "/Wheel_" + id], true));
            checks.push(check_chain([arm + "/Motor_" + id + "/Body", bearing,
                arm + "/Gearbox_" + id + "/Housing", arm + axle], true));
            if row == "M" { continue; }
            let mount = SKID + "/Cradle_" + id;
            let carrier = SKID + "/Suspension_" + id;
            let wheel = carrier + "/Wheel_" + id;
            checks.push(check_chain([SKID + "/Chassis", mount + "/Saddle",
                SKID + "/Motor_" + id + "/Body", mount + "/Transmission",
                SKID + "/Gearbox_" + id + "/Housing", mount + "/Saddle"], true));
            checks.push(check_chain([mount + "/Saddle", mount + "/Bushings",
                carrier + "/Guide/Rods", wheel + "/SuspensionPiston/Spindle", wheel], true));
        }
    }
    // Negative control uses real geometry. A missing prim also fails this check.
    checks.push(check_chain([STD + "/RockerL/Axle", STD + "/RockerR/Wheel_FR"], false));
    checks.push(check_chain([SKID + "/Chassis", SKID + "/Motor_FL/Body"], false));
    report_verdict(checks, "ROVER INSPECTION", "ROVER_INSPECTION");
}
