// Production contract for hardware watch lifetime. A Modbus watch and a serial
// line watch report a heartbeat even when no port is present; `UnwatchModbus` and
// `UnwatchSerialLines` must end it
// so no snapshot follows, and unwatching a watch that is not running is a
// visible rejection, as is a prefix that names no serial ports or an unknown
// parity, register kind or out-of-range period. The watch reads input
// registers (function 0x04) with even parity. Twin-close
// retirement is covered by the owner's unit test.

const PREFIX = "/dev/ttyUSB";
const LINES = #{ prefix: "/dev/ttyLUNCOABSENT", baud: 115200, target: "/World", mode: 2 };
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
    this.line_events = 0;
    this.lines_after_unwatch = 0;
    this.lines_empty = true;
    this.unwatched_at = ();
    let watch = cmd("WatchModbus", #{ prefix: PREFIX, baud: 9600, parity: "even", address: 1,
        registers: "input", start: 0, count: 1, period_ms: 500 });
    this.checks.push(t_true(watch.ok == true, "WatchModbus starts a watch: " + watch.to_string()));
    let bad = cmd("WatchModbus", #{ prefix: "ttyUSB", baud: 9600, address: 1, start: 0, count: 1, period_ms: 500 });
    this.checks.push(t_true(bad.ok == false && bad.error.contains("prefix must name serial ports"),
        "a prefix that names no serial ports is rejected: " + bad.to_string()));
    let lines = serial_feed::watch(LINES);
    this.checks.push(t_true(lines.ok == true, "WatchSerialLines starts a watch: " + lines.to_string()));
    for refusal in [
        [#{ prefix: "ttyACM0", baud: 115200 }, "prefix must name serial ports"],
        [#{ prefix: "/dev/ttyLUNCOREFUSED", baud: 1234 }, "unsupported baud rate 1234"],
        [#{ prefix: "/dev/ttyLUNCOREFUSED", baud: 115200, parity: "mark" }, "parity must be none, even or odd, not `mark`"],
    ] {
        let result = cmd("WatchSerialLines", refusal[0]);
        this.checks.push(t_true(result.ok == false && result.error.contains(refusal[1]),
            "WatchSerialLines rejects " + refusal[0].to_string() + ": " + result.to_string()));
    }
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
    if evt.name == "serial.lines" {
        this.line_events += 1;
        this.lines_empty = this.lines_empty && evt.value.prefix == LINES.prefix && evt.value.ports.len() == 0;
        if this.unwatched_at != () { this.lines_after_unwatch += 1; }
        return;
    }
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
    if this.phase == "watching" && this.snapshots >= 2 && this.line_events >= 2 {
        let ended = serial_feed::unwatch(LINES);
        this.checks.push(t_true(ended.ok == true && this.lines_empty,
            "UnwatchSerialLines ends a watch that reported no port: " + ended.to_string()));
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
        this.checks.push(t_true(this.lines_after_unwatch <= 1,
            "no line event follows the unwatch: " + this.lines_after_unwatch + " events"));
        let lines_again = serial_feed::unwatch(LINES);
        this.checks.push(t_true(lines_again.ok == false && lines_again.status == "rejected",
            "unwatching an ended line watch is rejected: " + lines_again.to_string()));
        let missing = cmd("UnwatchJson", #{ id: "never-started" });
        this.checks.push(t_true(missing.ok == false && missing.status == "rejected",
            "unwatching an unknown JSON watch is rejected: " + missing.to_string()));
        this.phase = "done";
        report_verdict(this.checks, "HARDWARE WATCH LIFECYCLE", "HARDWARE_WATCH_LIFECYCLE");
    }
}
