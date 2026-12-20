// On-screen notifications stay readable in Recent Events, as one windowed
// editor scene test.
//
// A toast fades after a few seconds. The test raises an error and an info
// notification through the prelude's `notify_kind`/`notify`, then requires
// `ReadRecentEvents` to return both under the `notification` source, at the
// level of their kind. Before they are raised, the same filtered read must be
// empty: Recent Events holds no notification nobody sent. The window World
// serves Recent Events, so each read is a `request_query` answered later.
const TEST_KIND = "editor";

const SOURCE = "notification";
const ERROR_TEXT = "Recent Events probe: lander paused";
const INFO_TEXT = "Recent Events probe: rover parked";
const MAX_ANSWERS = 600;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["ReadRecentEvents"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.checks = [];
    this.waited = 0;
    this.phase = "baseline";
    this.read = request_query("ReadRecentEvents", #{});
}

// The answered Recent Events read, or () while it is pending.
fn answered() {
    let answer = query_answer(this.read);
    if answer.status == "pending" { return (); }
    if answer.ok != true { throw "ReadRecentEvents failed: " + answer; }
    answer.data
}

fn finish(failure) {
    if failure != "" { this.checks.push(t_true(false, failure)); }
    this.phase = "done";
    report_verdict(this.checks, "RECENT EVENTS NOTIFICATIONS", "RECENT_EVENTS_NOTIFICATIONS");
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    let data = this.answered();
    if data == () { return; }
    // Counted in answers, one per window frame: simulated time can run far
    // ahead of the window.
    this.waited += 1;
    if this.waited > MAX_ANSWERS {
        this.finish("timed out in phase " + this.phase);
        return;
    }
    if this.phase == "baseline" {
        this.after = data.total;
        this.read = request_query("ReadRecentEvents", #{ source: SOURCE, after: this.after });
        this.phase = "empty";
        return;
    }
    if this.phase == "empty" {
        this.checks.push(t_true(data.events.len() == 0,
            "Recent Events has no notification before one is raised: " + data.events));
        let raised = notify_kind(ERROR_TEXT, "error");
        if raised.ok != true { throw "ShowNotification (error) was rejected: " + raised; }
        raised = notify(INFO_TEXT);
        if raised.ok != true { throw "ShowNotification (info) was rejected: " + raised; }
        this.phase = "raised";
    } else {
        let events = data.events;
        if events.len() >= 2 {
            this.checks.push(t_true(events.len() == 2, "each notification is recorded once: " + events));
            this.checks.push(t_true(events[0].message == ERROR_TEXT && events[0].level == "error",
                "an error notification is an error event: " + events[0]));
            this.checks.push(t_true(events[1].message == INFO_TEXT && events[1].level == "info",
                "a notification without a kind is an info event: " + events[1]));
            this.finish("");
            return;
        }
    }
    this.read = request_query("ReadRecentEvents", #{ source: SOURCE, after: this.after });
}
