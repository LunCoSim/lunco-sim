// Waypoint guidance near the arrival circle, for wheel and for skid steering:
// it still drives just outside, stops inside, and brakes through the motors
// when it arrives too fast. The scene has one guidance model for each case.
const TIMEOUT_TICKS = 600;
// The drive that still moves a rover: 35 % of the 0.2 cruise command.
const CRAWL = 0.07;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [], query_reads: ["CosimStatus"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.done = false;
    this.ticks = 0;
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.ticks += 1;
    let drive = #{};
    for row in query("CosimStatus").entities {
        if row.status == "Running" && "throttle_cmd" in row.outputs {
            drive[row.name.split("/").pop()] = row.outputs.throttle_cmd;
        }
    }
    if drive.len() < 6 && this.ticks < TIMEOUT_TICKS { return; }
    this.done = true;
    let checks = [t_true(drive.len() == 6, "every guidance model runs: " + drive)];
    if drive.len() == 6 {
        for steering in ["Wheel", "Skid"] {
            let outside = drive[steering + "Outside"];
            let inside = drive[steering + "Inside"];
            let fast = drive[steering + "Fast"];
            checks.push(t_true(outside >= CRAWL, steering + " steering still drives just outside the circle: " + outside));
            checks.push(t_true(abs(inside) < 1e-9, steering + " steering stops inside the circle: " + inside));
            checks.push(t_true(fast <= -CRAWL, steering + " steering brakes a fast arrival: " + fast));
        }
    }
    report_verdict(checks, "ROVER GUIDANCE APPROACH", "ROVER_GUIDANCE_APPROACH");
}
