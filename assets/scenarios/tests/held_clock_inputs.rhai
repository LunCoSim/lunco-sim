// @timing presentation
// A held clock does not collect the writes of a script that keeps running.
//
// While a recording prepares its first picture, for example until the terrain is
// baked, the clock is held and presentation scripts run in every frame. This
// script writes one port many more times than the input queue has places. Each
// write is for the step that has not come, so it replaces the one before. All
// are accepted, and the step that comes at last applies the last one. The notices
// of these commands do not fill the scripts' event queue either.
const TEST_KIND = "headless";
const WRITES_PER_CALL = 500;
const WRITES = 6000;

fn simulation_dependencies(me, ctx) {
    let lift = find_path("/World/Lift");
    #{ modelica_entities: [], entity_reads: [lift], entity_writes: [lift],
       query_reads: ["RecordingClockStatus", "RuntimeDiagnostics"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.lift = find_path("/World/Lift");
    this.written = 0;
    this.rejected = 0;
    this.error = "";
    this.last = 0.0;
    this.phase = "held";
    cmd("HoldRecordingClock", #{ held: true });
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    let clock = query("RecordingClockStatus");
    if this.phase == "held" {
        if !clock.held { return; }
        this.tick = clock_snapshot().sim_tick;
        for i in 0..WRITES_PER_CALL {
            this.written += 1;
            this.last = this.written.to_float() / (4.0 * WRITES);
            let result = cmd("SetPorts", #{ target: this.lift, writes: [["displacement", this.last]] });
            if !result.ok { this.rejected += 1; this.error = result.error; }
        }
        if this.written < WRITES { return; }
        this.held_ticks = clock_snapshot().sim_tick - this.tick;
        this.phase = "released";
        cmd("HoldRecordingClock", #{ held: false });
        return;
    }
    if clock.held || clock_snapshot().sim_tick < this.tick + 3 { return; }
    this.phase = "done";
    let faults = [];
    for finding in query("RuntimeDiagnostics").findings {
        if finding.code == "telemetry-event-overflow" { faults.push(finding.message); }
    }
    let target = input_port(this.lift, "displacement");
    report_verdict([
        t_true(this.held_ticks == 0, "the clock stood still during the writes: " + this.held_ticks),
        t_true(this.rejected == 0, `none of ${this.written} writes is rejected, but ${this.rejected}: ${this.error}`),
        t_true(faults.len() == 0, "the event queue keeps its events: " + faults),
        t_true(target == this.last, `the step applies the last write: ${target}, not ${this.last}`),
    ], "HELD CLOCK INPUTS", "HELD_CLOCK_INPUTS");
}
