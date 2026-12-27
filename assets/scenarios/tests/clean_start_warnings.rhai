// A scene authored without a fault starts without a logged warning or error,
// and a warning that is logged is seen by the same query.
//
// `LoggedWarnings` reads every line of this process since it started, so the
// clean check also covers application start and scene loading.
const TEST_KIND = "headless";

const BODY = "/CleanStart/Box";
const QUIET_TICKS = 120;
// The test driver's own progress reports ("scene blocker ...") depend on how
// busy the machine is and are not lines of the application.
const DRIVER = "lunco_scene_runner";

fn simulation_dependencies(me, ctx) {
    let body = find_path(BODY);
    #{ modelica_entities: [], entity_reads: [body], entity_writes: [body],
       query_reads: ["LoggedWarnings"], required_inputs: [] }
}

fn logged_after(cursor) {
    let logged = query("LoggedWarnings", #{ after: cursor });
    logged.entries = logged.entries.filter(|entry| entry.target != DRIVER);
    logged
}

fn on_start(me, ctx) {
    this.ticks = 0;
    this.cursor = ();
    this.checks = [];
    this.done = false;
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.ticks += 1;
    if this.ticks < QUIET_TICKS { return; }

    // 1. Quiet from process start until the scene has run for a while.
    if this.cursor == () {
        let start = logged_after(0);
        this.checks.push(t_true(start.dropped == 0,
            "the record no longer holds the start: " + start.dropped + " line(s) dropped"));
        for entry in start.entries {
            this.checks.push("a clean start logged " + entry.level + " " + entry.target
                + ": " + entry.message);
        }
        this.cursor = start.cursor;
        // 2. Known to warn: a physics body refuses a parent-relative rotation.
        let refused = cmd("RotateEntityLocal", #{ entity_id: find_path(BODY),
            rotation: [0.0, 0.0, 0.0, 1.0] });
        this.checks.push(t_true(refused.ok == false,
            "a physics body accepted a parent-relative rotation: " + refused));
        return;
    }

    let after = logged_after(this.cursor);
    let refusals = after.entries.filter(|entry| entry.level == "warning"
        && entry.target == "lunco_api::executor" && entry.message.contains("physics body"));
    this.checks.push(t_true(refusals.len() == 1 && after.entries.len() == 1,
        "the refused command is not the one line logged after the cursor: " + after.entries));
    this.checks.push(t_true(after.warnings >= 1 && after.cursor > this.cursor,
        "the counts and the cursor did not follow the logged warning: " + after));
    // 3. Reading does not log, and a cursor hides what came before it.
    let rest = logged_after(after.cursor);
    this.checks.push(t_true(rest.entries.is_empty() && rest.cursor == after.cursor,
        "reading the record added to it: " + rest.entries));
    this.done = true;
    report_verdict(this.checks, "CLEAN START WARNINGS", "CLEAN_START_WARNINGS");
}
