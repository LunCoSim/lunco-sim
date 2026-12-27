// The renderer refuses a shader that is not made for its place on the material, and names the
// prim, the file and the remedy. The volume shader that follows the contract is not refused.
const TEST_KIND = "render-contract";
const ROOT = "/VolumeContract";
const REFUSED = [
    #{ prim: "/OwnFragment", says: ["volume_with_fragment.wesl", "outputs:volume", "own @fragment", "light_along"] },
    #{ prim: "/NoFunction", says: ["volume_without_function.wesl", "outputs:volume", "light_along"] },
    #{ prim: "/OnSurface", says: ["uniform_medium.wesl", "on outputs:surface", "connect it to outputs:volume"] },
    #{ prim: "/ReadsDepth", says: ["surface_reads_depth.wesl", "prepass_depth", "outputs:volume"] },
];
const LIMIT_S = 20.0;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["RuntimeDiagnostics"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.elapsed = 0.0;
    this.done = false;
}

// The message about a prim, or nothing.
fn message_about(prim) {
    let diagnostics = query("RuntimeDiagnostics", #{});
    if diagnostics == () || diagnostics.ok == false { return (); }
    for finding in diagnostics.findings {
        if finding.producer == "shader-render" && finding.code == "render-shader-stage"
            && finding.severity == "error" && finding.message.contains("`" + ROOT + prim + "`") {
            return finding.message;
        }
    }
    ()
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.elapsed += dt();
    let waits = false;
    for part in REFUSED { if message_about(part.prim) == () { waits = true; } }
    if (waits || this.elapsed < 1.0) && this.elapsed < LIMIT_S { return; }
    let checks = [];
    for part in REFUSED {
        let message = message_about(part.prim);
        checks.push(t_true(message != (), part.prim + " was not refused"));
        if message == () { continue; }
        for text in part.says {
            checks.push(t_true(message.contains(text), part.prim + " is refused with \"" + text + "\": " + message));
        }
    }
    let fine = message_about("/Fine");
    checks.push(t_true(fine == (), "the volume that follows the contract was refused: " + fine));
    this.done = true;
    report_verdict(checks, "VOLUME CONTRACT", "VOLUME_CONTRACT");
}

fn on_stop(me, ctx) {
    if this.done { return; }
    this.done = true;
    report_verdict([t_true(false, "stopped before the shaders were judged")], "VOLUME CONTRACT", "VOLUME_CONTRACT");
}
