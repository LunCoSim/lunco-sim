// Both passive and tracking stations use the same upright stack.
fn mounted(lower, upper, inset) {
    let tolerance = 0.001;
    let gap = upper.min[1] - lower.max[1];
    let vertical = if inset { gap <= tolerance && upper.max[1] > lower.max[1] }
        else { gap.abs() <= tolerance };
    vertical
        && (upper.center[0] - lower.center[0]).abs() <= tolerance
        && (upper.center[2] - lower.center[2]).abs() <= tolerance
}

fn check(root) {
    let names = ["FootPad", "Tower", "Head", "Pedestal", "Antenna/Mast",
        "Antenna/YawHead/AzimuthCradle"];
    let paths = [];
    for name in names { paths.push(root + "/" + name); }
    let batch = query("QueryUsdPrims", #{paths: paths, attrs: ["visibility"],
        position: false, geometry_bounds: true});
    if batch == () || batch.records == () || batch.records.len() != names.len() {
        return ["Missing mast geometry at " + root];
    }
    let stack = [];
    for (part, i) in batch.records {
        if part.geometry_bounds == () || part.attrs.visibility == "invisible" {
            return ["Missing or hidden support at " + paths[i]];
        }
        stack.push(part.geometry_bounds);
    }
    let failures = [];
    // The tower enters the pad and cap. The antenna spindle enters the
    // azimuth bearing. Both faces of the pedestal meet their neighbours.
    for i in 1..stack.len() {
        let inset = i <= 2 || names[i] == "Antenna/YawHead/AzimuthCradle";
        if !mounted(stack[i-1], stack[i], inset) {
            failures.push(names[i-1] + " to " + names[i]);
        }
    }
    // Negative control using real geometry with the spindle omitted.
    if mounted(stack[3], stack[5], true) { failures.push("cradle bypasses spindle"); }
    failures
}
