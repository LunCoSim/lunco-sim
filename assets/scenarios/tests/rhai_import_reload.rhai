// A rerun scenario uses the current text of a module it imports from the engine
// library, as one windowed editor scene test.
//
// parent.rhai never changes. It imports marker.rhai through its lunco:// address
// and emits what the module returns. The test edits only the module, waits for
// hot reload, stops the parent and runs it again:
//   A          the checked-in text
//   B          an edit is used by the rerun
//   broken     a syntax error (the negative case): the rerun is refused, names
//              the file and line, and does not run the older module
//   C          a corrected file recovers without restarting the app
// Finally the checked-in text is written back.
const TEST_KIND = "editor";

const MODULE = "marker.rhai";
const PARENT = "lunco://scenes/tests/rhai_import_reload/parent.rhai";
const HOST = "/RhaiImportReload/Host";
const WINDOW_FRAMES = 1800;
// Window answers to wait for: a file change to be picked up, and a refused run
// to prove that it emits nothing.
const SETTLE_FRAMES = 120;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["ReadExposures"], required_inputs: [] }
}

fn module_text(mark) {
    "// The rhai_import_reload test edits this module and restores it.\nfn marker() { \"" + mark + "\" }\n"
}

fn steps() {
    [
        #{ name: "A", text: (), expected: "A" },
        #{ name: "B", text: module_text("B"), expected: "B" },
        #{ name: "broken", text: "fn marker() { \"X\" }\nfn other() { let = 1 }\n", expected: () },
        #{ name: "C", text: module_text("C"), expected: "C" },
    ]
}

fn on_start(me, ctx) {
    this.checks = [];
    this.step = 0;
    this.heard = [];
    this.running = false;
    this.phase = "edit";
}

fn on_event(me, evt, ctx) {
    if evt.name == "IMPORT_RELOAD_MARKER" { this.heard.push(evt.value); }
}

fn finish(failure) {
    if failure != "" {
        this.checks.push(t_true(false, failure));
        cmd("SaveSourceText", #{ twin_root: twin_root(), relative_path: MODULE, text: module_text("A"), update: false });
    }
    this.phase = "done";
    report_verdict(this.checks, "RHAI IMPORT RELOAD", "RHAI_IMPORT_RELOAD");
}

// True once the module on disk holds `text`; false while the write is pending.
fn save(text) {
    let saved = this.window_command("save", "SaveSourceText",
        #{ twin_root: twin_root(), relative_path: MODULE, text: text, update: false });
    if saved == () { return false; }
    if saved.ok != true { throw "SaveSourceText was rejected: " + saved; }
    true
}

fn advance(phase) {
    this.phase = phase;
    this.waited = 0;
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    if this.window_overdue(WINDOW_FRAMES) {
        this.finish("timed out in phase " + this.phase + " of step " + this.step + "; heard " + this.heard);
        return;
    }
    let step = if this.phase == "restore" { () } else { steps()[this.step] };
    if this.phase == "edit" {
        if step.text != () && !this.save(step.text) { return; }
        this.advance("settle");
        this.settled_at = this.window_beats + SETTLE_FRAMES;
    } else if this.phase == "settle" {
        if step.text != () && this.window_beats < this.settled_at { return; }
        if this.running {
            let stopped = cmd("StopScenario", #{ target: find_path(HOST) });
            if cmd_refused(stopped) { this.finish("StopScenario refused before " + step.name + ": " + stopped); return; }
            this.running = false;
        }
        this.advance("run");
    } else if this.phase == "run" {
        this.heard = [];
        this.run = cmd("RunScenarioAsset", #{ target: find_path(HOST), source_asset: PARENT }).id;
        this.settled_at = this.window_beats + SETTLE_FRAMES;
        this.advance("running");
    } else if this.phase == "running" {
        let result = command_result(this.run);
        if step.expected == () {
            if this.window_beats < this.settled_at { return; }
            this.checks.push(t_true(result.ok != true && result.status != "pending", "a broken import refuses the run: " + result));
            let error = "" + result.error;
            this.checks.push(t_true(error.contains(MODULE) && error.contains("line 2"), "the refusal names the file and line: " + error));
            this.checks.push(t_true(this.heard.len() == 0, "no older module runs in its place: " + this.heard));
        } else {
            if this.heard.len() == 0 { return; }
            this.checks.push(t_true(this.heard[0] == step.expected, "run " + step.name + " uses the current module: " + this.heard));
            this.running = true;
        }
        this.step += 1;
        this.advance(if this.step == steps().len() { "restore" } else { "edit" });
    } else if this.phase == "restore" {
        if this.save(module_text("A")) { this.finish(""); }
    }
}
