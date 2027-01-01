// Zero-travel raycast wheels carry a dynamic rover.
//
// The Rucheyok rover mounts its four wheels on `rigid.usda`: no spring travel,
// so each axle must rest one wheel radius above the ground. The rover falls from
// a height that leaves its wheels clear of the ground, lands, drives and brakes.
// The falling wheels are the negative case: they must report no support, so the
// support checks cannot pass on a fabricated contact.
const ROVER = "/RigidWheelSupport/Rover";
const WHEELS = ["FL", "FR", "RL", "RR"];
const RADIUS_M = 0.4;
const CLEAR_M = 0.05;
const HEIGHT_TOLERANCE_M = 0.01;
// An 800 kg hull and four 25 kg wheels under lunar gravity.
const WEIGHT_N = 900.0 * 1.62;
const SETTLED_S = 4.0;
const DRIVEN_S = 8.0;
const STOPPED_S = 11.0;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [find_path(ROVER)], entity_reads: vessel_descendants(find_path(ROVER)),
       entity_writes: [], query_reads: ["QueryPhysicsState"], required_inputs: [] }
}

fn wheel(corner) { find_path(ROVER + "/Wheel_" + corner) }

// The latest wheel contacts of the rover, by corner.
fn supports() {
    let found = #{};
    for contact in query("QueryPhysicsState", #{ id: find_path(ROVER) }).wheel_contacts {
        for corner in WHEELS {
            if contact.wheel_usd_prim_path.ends_with("/Wheel_" + corner) { found[corner] = contact; }
        }
    }
    found
}

fn on_start(me, ctx) {
    this.checks = [];
    this.phase = "falling";
    this.elapsed = 0.0;
    this.falling_samples = 0;
    this.falling_contacts = 0;
    this.lowest_m = 1000.0;
}

fn finish() {
    this.phase = "done";
    report_verdict(this.checks, "RIGID WHEEL SUPPORT", "RIGID_WHEEL_SUPPORT");
}

fn check_support(label) {
    let load = 0.0;
    let contacts = supports();
    for corner in WHEELS {
        let height = world_pos(wheel(corner))[1];
        let state = contacts[corner];
        print("[rigid-wheel] " + label + " " + corner + " hub=" + height
            + " load=" + if state == () { "none" } else { state.normal_force_n });
        this.checks.push(t_true((height - RADIUS_M).abs() < HEIGHT_TOLERANCE_M,
            label + ": axle " + corner + " rests one radius above the ground, got " + height + " m"));
        this.checks.push(t_true(state != () && state.contact_valid && state.normal_force_n > 0.0,
            label + ": wheel " + corner + " is in contact and carries load"));
        if state != () {
            load += state.normal_force_n;
            let ports = port_map(wheel(corner), ["wheel_load", "suspension_compression"]);
            this.checks.push(t_true(ports.wheel_load == state.normal_force_n
                && ports.suspension_compression == state.suspension_compression_m,
                label + ": the ports of wheel " + corner + " give its load and spring travel, got " + ports));
        }
    }
    this.checks.push(t_true((load - WEIGHT_N).abs() < 0.01 * WEIGHT_N,
        label + ": the wheels carry the rover weight " + WEIGHT_N + " N, got " + load + " N"));
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    this.elapsed += dt();
    let rover = find_path(ROVER);
    if this.phase == "falling" {
        brake(rover);
        for corner in WHEELS {
            if world_pos(wheel(corner))[1] < RADIUS_M + CLEAR_M { this.phase = "landing"; }
        }
        if this.phase == "falling" {
            this.falling_samples += 1;
            let contacts = supports();
            for corner in contacts.keys() {
                let state = contacts[corner];
                if state.contact_valid || state.normal_force_n > 0.0 { this.falling_contacts += 1; }
            }
        }
        return;
    }
    if this.phase == "landing" {
        brake(rover);
        if this.elapsed < SETTLED_S { return; }
        this.checks.push(t_true(this.falling_samples > 10 && this.falling_contacts == 0,
            "wheels in free fall report no support: " + this.falling_contacts + " contacts in "
            + this.falling_samples + " samples"));
        this.check_support("at rest");
        this.start = world_pos(rover);
        this.phase = "driving";
        return;
    }
    if this.phase == "driving" {
        drive(rover, 0.5, 0.0);
        if this.elapsed < DRIVEN_S { return; }
        let here = world_pos(rover);
        let travel = hypot(here[0] - this.start[0], here[2] - this.start[2]);
        this.checks.push(t_true(travel > 0.5, "traction moves the rover, travelled " + travel + " m"));
        this.phase = "braking";
        return;
    }
    brake(rover);
    if this.elapsed < STOPPED_S - dt() * 1.5 { this.last = world_pos(rover); return; }
    let here = world_pos(rover);
    if this.elapsed < STOPPED_S { this.last = here; return; }
    let speed = hypot(here[0] - this.last[0], here[2] - this.last[2]) / dt();
    this.checks.push(t_true(speed < 0.02, "the brakes stop the rover, still at " + speed + " m/s"));
    this.check_support("after braking");
    this.finish();
}
