// A shader that does not compile must say so: each of the three broken
// shaders of this scene is named with its file, line and reason, and the one
// good shader is not.
const TEST_KIND = "render-contract";
const LIMIT_S = 60.0;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["RuntimeDiagnostics"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.elapsed = 0.0;
    this.done = false;
}

fn shader_findings() {
    let diagnostics = query("RuntimeDiagnostics", #{});
    if diagnostics == () || diagnostics.ok == false { return []; }
    diagnostics.findings.filter(|finding|
        finding.producer == "shader-render" && finding.severity == "error")
}

fn named(findings, texts) {
    findings.some(|finding| texts.all(|text| finding.message.contains(text)))
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.elapsed += dt();
    let findings = shader_findings();
    // The pipelines compile in the background, so wait for all three.
    if findings.len() < 3 && this.elapsed < LIMIT_S { return; }
    this.done = true;
    let all = findings.map(|finding| finding.message);
    report_verdict([
        t_true(named(findings, ["reserved_word.wesl", "line 6: ", "reserved word `patch`"]),
            "the reserved word has its file, line and reason: " + all),
        t_true(named(findings, ["type_error.wesl:6: ", "`level`", "f32"]),
            "the type error has its file, line and reason: " + all),
        t_true(named(findings, ["missing_import.wesl:2: ", "nowhere"]),
            "the missing import has its file, line and reason: " + all),
        t_true(findings.len() == 3, "only the broken shaders are reported: " + all),
    ], "SHADER COMPILE ERRORS", "SHADER_COMPILE_ERRORS");
}

fn on_stop(me, ctx) {
    if !this.done {
        this.done = true;
        report_verdict(["the test stopped before the shaders were reported"],
            "SHADER COMPILE ERRORS", "SHADER_COMPILE_ERRORS");
    }
}
