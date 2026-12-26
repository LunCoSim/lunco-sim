// Tall raycast rovers park on a five-degree slope.
//
// Each rover carries 600 kg centred 1.6 m above its chassis: m = 1.7 t, contact
// to centre of mass h = 1.7 m, I = 1.5 t m2 about the wheel axis across the
// slope direction and 2.2 t m2 for the rover that faces it. m*h2/I is about 3.2
// and 2.2, so a correction sized for a point mass overshoots the contact slip.
const TEST_KIND = "headless";
const ROOT = "/ParkingTallVehicle";
const ALONG = ROOT + "/RoverAlong";
const ACROSS = ROOT + "/RoverAcross";
const FREE = ROOT + "/RoverUnbraked";
const SETTLE_S = 10.0;
const HOLD_S = 60.0;
const HOLD_LIMIT_M = 0.01;
const ROLL_LIMIT_M = 0.25;

fn simulation_dependencies(me, ctx) {
    let rovers = [find_path(ALONG), find_path(ACROSS), find_path(FREE)];
    #{modelica_entities: rovers, entity_reads: rovers, entity_writes: rovers,
      query_reads: ["QueryPhysicsState"], required_inputs: []}
}

fn on_start(me, ctx) {
    this.along = find_path(ALONG); this.across = find_path(ACROSS); this.free = find_path(FREE);
    this.phase = "settle"; this.elapsed = 0.0; this.checks = [];
}

fn enter(phase) { this.phase = phase; this.elapsed = 0.0; }
fn moved(rover, from) { vlen(vsub(world_pos(rover), from)) }

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    this.elapsed += dt();
    if this.phase == "settle" {
        if this.elapsed < SETTLE_S { return; }
        this.checks.push(t_true(port(this.along, "brake") > 0.5 && port(this.across, "brake") > 0.5
            && port(this.free, "brake") < 0.5, "each rover starts with its authored brake"));
        this.along_start = world_pos(this.along); this.across_start = world_pos(this.across);
        this.free_start = world_pos(this.free);
        this.along_drift = 0.0; this.across_drift = 0.0;
        this.enter("hold");
        return;
    }
    if this.phase == "hold" {
        this.along_drift = max(this.along_drift, moved(this.along, this.along_start));
        this.across_drift = max(this.across_drift, moved(this.across, this.across_start));
        if this.elapsed < HOLD_S { return; }
        let rolled = moved(this.free, this.free_start);
        print("PARKING_TALL_VEHICLE_M along=" + this.along_drift + " across=" + this.across_drift
            + " unbraked=" + rolled);
        this.checks.push(t_true(this.along_drift <= HOLD_LIMIT_M,
            "a tall rover facing the slope holds within one centimetre for a minute; moved " + this.along_drift));
        this.checks.push(t_true(this.across_drift <= HOLD_LIMIT_M,
            "a tall rover across the slope holds within one centimetre for a minute; moved " + this.across_drift));
        this.checks.push(t_true(rolled > ROLL_LIMIT_M, "the same rover without its brake rolls; moved " + rolled));
        let claim = cmd("ClaimControl", #{target: this.along});
        if claim == () || claim.ok != true { throw "Control claim rejected"; }
        this.enter("claim");
        return;
    }
    if this.phase == "claim" {
        if !is_controlled(this.along) {
            if this.elapsed > 5.0 { throw "Control claim did not take effect"; }
            return;
        }
        let write = cmd("SetPorts", #{target: this.along, writes: [["brake", 0.0]]});
        if write == () || write.ok != true { throw "Brake release rejected"; }
        this.roll_start = world_pos(this.along);
        this.enter("roll");
        return;
    }
    if this.phase == "roll" {
        let rolled = moved(this.along, this.roll_start);
        if rolled < ROLL_LIMIT_M && this.elapsed < HOLD_S { return; }
        this.checks.push(t_true(port(this.along, "brake") < 0.5 && rolled >= ROLL_LIMIT_M,
            "the controlling session can take the brake off; moved " + rolled));
        let release = cmd("ReleaseControlClaim", #{target: this.along});
        if release == () || release.ok != true { throw "Control release rejected"; }
        this.enter("released");
        return;
    }
    if this.phase == "released" {
        if this.elapsed < SETTLE_S { return; }
        this.checks.push(t_true(!is_controlled(this.along) && port(this.along, "brake") > 0.5,
            "after release the brake is on again"));
        this.along_start = world_pos(this.along); this.along_drift = 0.0;
        this.enter("parked");
        return;
    }
    this.along_drift = max(this.along_drift, moved(this.along, this.along_start));
    if this.elapsed < SETTLE_S { return; }
    this.phase = "done";
    this.checks.push(t_true(this.along_drift <= HOLD_LIMIT_M,
        "the released rover is parked; moved " + this.along_drift));
    report_verdict(this.checks, "PARKING TALL VEHICLE", "PARKING_TALL_VEHICLE");
}
