// A gearbox above its torque rating pauses its own vehicle and nothing else.
const TEST_KIND = "headless";
const WEAK = "/DrivetrainOverload/RoverWeakGear";
const RATED = "/DrivetrainOverload/RoverRated";
const OVERLOAD_PORTS = ["gear_overload_FL", "gear_overload_FR", "gear_overload_RL", "gear_overload_RR"];

fn simulation_dependencies(me, ctx) {
    let rovers = [find_path(WEAK), find_path(RATED)];
    #{modelica_entities: rovers, entity_reads: rovers, entity_writes: rovers,
      query_reads: ["QueryPhysicsState", "GetReadiness", "ReadPorts"], required_inputs: []}
}

fn on_start(me, ctx) {
    this.weak = find_path(WEAK); this.rated = find_path(RATED);
    this.started = (); this.paused_at = (); this.done = false;
    this.overload_events = 0; this.weak_reports = 0; this.other_reports = 0;
    this.explained = false; this.rated_overload = 0.0;
    subscribe("drivetrain_overload"); subscribe("simulation-object-paused");
}

fn on_event(me, evt, ctx) {
    if evt.name == "drivetrain_overload" && evt.source == this.weak { this.overload_events += 1; }
    if evt.name != "simulation-object-paused" { return; }
    if evt.source != this.weak { this.other_reports += 1; return; }
    this.weak_reports += 1;
    this.explained = evt.severity == "Warning"
        && evt.value.contains("drivetrain:gear-torque-over-rating")
        && evt.value.contains("gear_overload_FL=") && !evt.value.contains("gear_overload_FR=");
}

fn on_tick(me, ctx) {
    if this.done { return; }
    if this.started == () {
        // The rovers settle at rest: no gearbox is loaded and nothing pauses.
        if sim_tick() < 180 { return; }
        this.quiet = !query("QueryPhysicsState", #{id: this.weak}).simulation_object_paused
            && this.weak_reports == 0 && this.other_reports == 0;
        for rover in [this.weak, this.rated] {
            let result = drive(rover, 1.0, 0.0);
            if result == () || result.ok != true { throw "Drive command rejected"; }
        }
        this.started = sim_tick();
        return;
    }
    let weak = query("QueryPhysicsState", #{id: this.weak});
    for port in read_ports(this.rated, OVERLOAD_PORTS).ports {
        this.rated_overload = max(this.rated_overload, port.value);
    }
    if this.paused_at == () {
        if weak.simulation_object_paused {
            this.paused_at = sim_tick();
            this.weak_pose = world_pos(this.weak);
            this.rated_pose = world_pos(this.rated);
        } else if sim_tick() - this.started < 300 { return; }
    }
    if this.paused_at != () && sim_tick() - this.paused_at < 300 { return; }
    this.done = true;
    let held = this.paused_at != ();
    let rated = query("QueryPhysicsState", #{id: this.rated});
    let ready = query("GetReadiness", #{});
    report_verdict([
        t_true(this.quiet, "no vehicle pauses before a gearbox is loaded"),
        t_true(this.overload_events == 1, "the overloaded gearbox reports one event; got " + this.overload_events),
        t_true(held && weak.simulation_object_paused, "the overload policy pauses the overloaded vehicle"),
        t_true(this.weak_reports == 1 && this.explained, "one warning names the condition and the overloaded gearbox"),
        t_true(held && world_pos(this.weak) == this.weak_pose, "the paused vehicle keeps its pose"),
        t_true(held && !rated.simulation_object_paused
            && vlen(vsub(world_pos(this.rated), this.rated_pose)) > 0.5, "the second vehicle keeps driving"),
        t_true(this.rated_overload == 0.0 && this.other_reports == 0,
            "a vehicle within its rating publishes no overload and is not paused"),
        t_true(ready.ready && !ready.world_hold && !ready.faulted, "the scene stays ready without a fault"),
    ], "DRIVETRAIN OVERLOAD", "DRIVETRAIN_OVERLOAD");
}
