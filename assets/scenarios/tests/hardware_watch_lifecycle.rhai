// Production contract for hardware watch lifetime. A Modbus watch reports a
// heartbeat snapshot even when no port is present; `UnwatchModbus` must end it
// so no snapshot follows, and unwatching a watch that is not running is a
// visible rejection, as is a prefix that names no serial ports or an unknown
// parity, register kind or out-of-range period. The watch reads input
// registers (function 0x04) with even parity. Twin-close
// retirement is covered by the owner's unit test.

const PREFIX = "/dev/ttyUSB";
const QUIET_S = 2.0;
const TIMEOUT_S = 20.0;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [], query_reads: [], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.checks = [];
    this.phase = "watching";
    this.started = timestamp();
    this.snapshots = 0;
    this.after_unwatch = 0;
    this.unwatched_at = ();
    let watch = cmd("WatchModbus", #{ prefix: PREFIX, baud: 9600, parity: "even", address: 1,
        registers: "input", start: 0, count: 1, period_ms: 500 });
    this.checks.push(t_true(watch.ok == true, "WatchModbus starts a watch: " + watch.to_string()));
    let bad = cmd("WatchModbus", #{ prefix: "ttyUSB", baud: 9600, address: 1, start: 0, count: 1, period_ms: 500 });
    this.checks.push(t_true(bad.ok == false && bad.error.contains("prefix must name serial ports"),
        "a prefix that names no serial ports is rejected: " + bad.to_string()));
    let refused = [
        [#{ parity: "mark" }, "parity must be none, even or odd, not `mark`"],
        [#{ registers: "coils" }, "registers must be holding or input, not `coils`"],
        [#{ period_ms: 5 }, "period_ms must be 20 to 60000, not 5"],
    ];
    for refusal in refused {
        let params = #{ prefix: "/dev/ttyLUNCOREFUSED", baud: 9600, address: 1, start: 0, count: 1, period_ms: 500 };
        params.mixin(refusal[0]);
        let result = cmd("WatchModbus", params);
        this.checks.push(t_true(result.ok == false && result.error.contains(refusal[1]),
            "WatchModbus rejects " + refusal[0].to_string() + ": " + result.to_string()));
    }
}

fn on_event(me, evt, ctx) {
    if evt.name != "modbus.snapshot" { return; }
    this.snapshots += 1;
    if this.unwatched_at != () { this.after_unwatch += 1; }
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    if this.started.elapsed > TIMEOUT_S {
        this.checks.push(t_true(false, "watch lifecycle timed out in phase " + this.phase));
        this.phase = "done";
        report_verdict(this.checks, "HARDWARE WATCH LIFECYCLE", "HARDWARE_WATCH_LIFECYCLE");
        return;
    }
    if this.phase == "watching" && this.snapshots >= 2 {
        let unwatch = cmd("UnwatchModbus", #{ prefix: PREFIX });
        this.checks.push(t_true(unwatch.ok == true, "UnwatchModbus ends the running watch: " + unwatch.to_string()));
        this.unwatched_at = timestamp();
        this.phase = "quiet";
        return;
    }
    // One snapshot may already be in flight when the watch ends.
    if this.phase == "quiet" && this.unwatched_at.elapsed > QUIET_S {
        this.checks.push(t_true(this.after_unwatch <= 1,
            "no heartbeat follows the unwatch: " + this.after_unwatch + " snapshots"));
        let again = cmd("UnwatchModbus", #{ prefix: PREFIX });
        this.checks.push(t_true(again.ok == false && again.status == "rejected",
            "unwatching an ended watch is rejected: " + again.to_string()));
        let missing = cmd("UnwatchJson", #{ id: "never-started" });
        this.checks.push(t_true(missing.ok == false && missing.status == "rejected",
            "unwatching an unknown JSON watch is rejected: " + missing.to_string()));
        this.phase = "done";
        report_verdict(this.checks, "HARDWARE WATCH LIFECYCLE", "HARDWARE_WATCH_LIFECYCLE");
    }
}
