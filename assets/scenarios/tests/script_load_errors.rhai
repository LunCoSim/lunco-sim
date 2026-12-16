// Twin tool hot reload and script load errors, as one windowed editor scene
// test. The window World serves Recent Events, so each read is a
// `request_query` answered on a later tick.
//
// The Twin around this scene ships a valid tool. The test checks that its load
// raised nothing, writes a syntax error into it through `SaveSourceText`, and
// requires hot reload to raise a warning that names the Twin, the file and the
// Rhai position, without the Twin's mount identity, while the installed tool
// keeps working. A valid edit must then replace the installed tool. Finally the
// checked-in text is written back. The constants below are the fixture text.
const TEST_KIND = "editor";

const FILE = "tools/load_error_probe.rhai";
const OK_TEXT = "// Valid fixture text; the script_load_errors test breaks it and restores it.\nfn marker() { 1 }\n";
const BROKEN_TEXT = "fn marker() { let = 1 }\n";
const EDITED_TEXT = "fn marker() { 2 }\n";
const TIMEOUT_TICKS = 3600;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["ReadRecentEvents", "GetReadiness"], required_inputs: [] }
}

// Recent Events warnings about the probe file failing to load, or () while
// the window World has not answered the latest read yet. Each answered read
// starts the next one, so a phase always sees the newest history.
fn load_failures() {
    if this.read == () {
        this.read = request_query("ReadRecentEvents", #{});
        return ();
    }
    let answer = query_answer(this.read);
    if answer.status == "pending" { return (); }
    this.read = ();
    if answer.ok != true { throw "ReadRecentEvents failed: " + answer; }
    let found = [];
    for event in answer.data.events {
        if event.message.contains("script.load-failed") && event.message.contains("load_error_probe.rhai") {
            found.push(event.message);
        }
    }
    found
}

// The probe tool's answer, or () while it cannot be imported.
fn marker() {
    let value = ();
    try {
        import "load_error_probe" as probe;
        value = probe::marker();
    } catch (error) {
        value = ();
    }
    value
}

fn save(text) {
    let saved = cmd("SaveSourceText", #{ twin_root: twin_root(), relative_path: FILE, text: text, update: false });
    if saved.ok != true { throw "SaveSourceText " + FILE + " was rejected: " + saved; }
}

fn on_start(me, ctx) {
    this.phase = "valid";
    this.checks = [];
    this.waited = 0;
    this.read = ();
}

fn finish(failure) {
    if failure != "" { this.checks.push(t_true(false, failure)); }
    this.phase = "done";
    report_verdict(this.checks, "SCRIPT LOAD ERRORS", "SCRIPT_LOAD_ERRORS");
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    this.waited += 1;
    if this.waited > TIMEOUT_TICKS {
        if this.phase != "valid" { save(OK_TEXT); }
        this.finish("timed out in phase " + this.phase);
        return;
    }
    if this.phase == "valid" {
        if this.waited < 120 { return; }
        let failures = this.load_failures();
        if failures == () { return; }
        this.checks.push(t_true(failures.len() == 0,
            "a valid script raises no load failure: " + failures));
        this.tick = sim_tick();
        save(BROKEN_TEXT);
        this.phase = "broken";
        this.waited = 0;
        return;
    }
    if this.phase == "broken" {
        let failures = this.load_failures();
        if failures == () { return; }
        let twin_entry = ();
        for message in failures {
            if message.contains("Script load errors / " + FILE) { twin_entry = message; }
        }
        if twin_entry == () { return; }
        this.checks.push(t_true(failures.len() == 1, "the syntax error is raised once in Recent Events: " + failures));
        this.checks.push(t_true(twin_entry.contains("line 1"), "the warning carries the Rhai position: " + twin_entry));
        this.checks.push(t_true(!twin_entry.contains("twin://"), "the warning names the Twin, not its mount: " + twin_entry));
        this.checks.push(t_true(sim_tick() > this.tick, "the simulation keeps advancing"));
        this.checks.push(t_true(query("GetReadiness").faulted == false, "a broken script file does not fault the app"));
        this.checks.push(t_true(marker() == 1, "the installed tool keeps working while its file is broken: " + marker()));
        save(EDITED_TEXT);
        this.phase = "edited";
        this.waited = 0;
        return;
    }
    if this.phase == "edited" {
        if marker() != 2 { return; }
        this.checks.push(t_true(true, "a valid edit replaces the installed Twin tool"));
        save(OK_TEXT);
        this.finish("");
    }
}
