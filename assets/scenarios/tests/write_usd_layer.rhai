// A whole USD layer is written with one command, and `NewDocument` and
// `OpenFile` answer with the document they opened.
//
// The Twin around this scene holds `part.usda` and `user.usda`, which
// references it. The test rewrites `user.usda` with its own checked-in text, so
// a passing run changes no tracked file, and it asks for broken versions of it,
// which must leave the file alone. A layer written into a new folder goes
// beneath `target/`.
const TEST_KIND = "headless";

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [], query_reads: ["InspectUsdDocument"], required_inputs: [] }
}

fn folder() { "lunco://scenes/tests/write_usd_layer/" }

// The checked-in text of `user.usda` with `reference` as its only arc.
fn user(reference) {
    "#usda 1.0\n(\n    defaultPrim = \"World\"\n    upAxis = \"Y\"\n    metersPerUnit = 1.0\n)\n\n"
        + "def Xform \"World\"\n{\n    def Xform \"Part\" (\n        prepend references = " + reference
        + "\n    )\n    {\n    }\n}\n"
}

fn part() { "#usda 1.0\n(\n    defaultPrim = \"Part\"\n)\n\ndef Xform \"Part\"\n{\n}\n" }

fn outside() { twin_root().split("/assets/")[0] + "/target/scene-tests/write_usd_layer/new folder/part.usda" }

fn write(path, text) { cmd("WriteUsdLayer", #{ path: path, text: text }) }

// Ask for step `n`, or () when there are no more.
fn ask(n) {
    let good = user("@./part.usda@</Part>");
    let at = folder() + "user.usda";
    switch n {
        0 => write(at, good),
        1 => write(at, user("@./missing.usda@")),
        2 => write(at, user("@./part.usda@</Nothing>")),
        3 => write(at, "#usda 1.0\n\ndef Xform World\n{\n}\n"),
        4 => write(at, good + "{\n"),
        // A new layer already reaches the files of its Twin.
        5 => write(twin_root() + "/never.usda", user("@twin:/part.usda@</Nothing>")),
        6 => write("user.usda", good),
        7 => write(outside(), part()),
        8 => write(outside(), part()),
        9 => cmd("OpenFile", #{ path: twin_root() + "/user.usda" }),
        10 => write(at, good),
        11 => cmd("ApplyUsdOps", #{ doc_id: this.doc, label: "unsaved edit", ops: [#{ AddPrim: #{
            edit_target: "@root@", parent_path: "/World", name: "Unsaved", type_name: "Xform",
            reference: (), reference_prim_path: () } }] }),
        12 => write(at, good),
        13 => cmd("OpenFile", #{ path: twin_root() + "/never.usda" }),
        14 => cmd("NewDocument", #{ kind: "usd" }),
        15 => cmd("NewDocument", #{ kind: "sysml" }),
        16 => cmd("NewDocument", #{ kind: "modelica" }),
        17 => cmd("NewDocument", #{ kind: "" }),
        18 => cmd("NewDocument", #{ kind: "no-such-kind" }),
        19 => write("twin://write_usd_layer/new/user.usda", user("@../missing.usda@")),
        20 => write("twin://write_usd_layer/user.usda/below.usda", part()),
        _ => (),
    }
}

// What step `n` must answer: the reason of a refusal, or the answer's field.
fn wanted(n) {
    let ok = |field| #{ field: field };
    let no = |reason| #{ reason: reason };
    [
        ok.call("path"),
        no.call("line 11: the referenced layer @./missing.usda@ was not found"),
        no.call("line 11: @./part.usda@</Nothing>, referenced by /World/Part, has no such prim"),
        no.call("--> 3:"),
        no.call("line 16: `{` is never closed"),
        no.call("line 11: @twin:/part.usda@</Nothing>, referenced by /World/Part, has no such prim"),
        no.call("must be absolute"),
        ok.call("path"),
        ok.call("path"),
        ok.call("doc_id"),
        ok.call("doc_id"),
        ok.call("generation"),
        no.call("unsaved edits"),
        no.call("never.usda"),
        ok.call("doc_id"),
        ok.call("doc_id"),
        ok.call("doc_id"),
        ok.call("doc_id"),
        no.call("cannot create a `no-such-kind` document"),
        no.call("line 11: the referenced layer @../missing.usda@ was not found"),
        no.call("Not a directory"),
    ][n]
}

fn judge(n, answer) {
    let want = wanted(n);
    if "reason" in want {
        this.checks.push(t_true(answer.ok != true && ("" + answer.error).contains(want.reason),
            "step " + n + " is refused with `" + want.reason + "`: " + answer));
        return;
    }
    let field = want.field;
    this.checks.push(t_true(answer.ok == true && answer.status == "applied" && field in answer.data,
        "step " + n + " answers with `" + field + "`: " + answer));
    if answer.ok != true || !("data" in answer) { return; }
    if n == 0 || n == 8 { this.checks.push(t_true(answer.data.created == false, "step " + n + " replaced a file: " + answer)); }
    if n == 9 {
        this.doc = answer.data.doc_id;
        let opened = query("InspectUsdDocument", #{ doc_id: this.doc, path: "/World/Part" });
        this.checks.push(t_true(!opened.dirty && opened.composition.dependencies == ["./part.usda"]
            && !("" + opened.prim.references).contains("Nothing") && ("" + opened.prim.references).contains("/Part"),
            "every refused write left the file alone: " + opened));
    }
    if n == 10 { this.checks.push(t_true(answer.data.doc_id == this.doc, "the open document took the text: " + answer)); }
}

fn on_start(me, ctx) {
    this.ticks = 0;
    this.step = 0;
    this.request = ();
    this.checks = [];
    this.done = false;
}

fn finish() {
    this.done = true;
    report_verdict(this.checks, "WRITE USD LAYER", "WRITE_USD_LAYER");
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.ticks += 1;
    if this.ticks > 20000 {
        this.checks.push(t_true(false, "timed out at step " + this.step));
        this.finish();
        return;
    }
    if this.request == () {
        this.request = this.ask(this.step);
        if this.request == () { this.finish(); return; }
    } else if this.request.status == "pending" {
        this.request = command_result(this.request.id);
    }
    if this.request.status == "pending" { return; }
    this.judge(this.step, this.request);
    this.request = ();
    this.step += 1;
}
