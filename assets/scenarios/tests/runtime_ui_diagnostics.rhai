// Runtime UI surface diagnostics. `scripts/api/test_runtime_ui_diagnostics.py`
// opens a Twin whose surfaces each fail one way, calls these verdicts through
// the production REPL, then repairs the Twin's files and checks they clear.

fn ui_findings() {
    let out = [];
    for finding in query("GetDiagnostics", #{scope: "runtime"}).diagnostics {
        if finding.source == "runtime-ui" { out.push(finding); }
    }
    out
}

fn ui_finding(code, surface) {
    for finding in ui_findings() {
        if finding.code == code && finding.subject == surface { return finding; }
    }
    ()
}

fn names(code, surface, file) {
    let finding = ui_finding(code, surface);
    finding != () && finding.message.contains(file)
}

fn ui_finding_count() { ui_findings().len() }

// Recent Events entries from the runtime UI that name `surface`.
fn raised(surface) {
    let count = 0;
    for event in query("ReadRecentEvents", #{source: "runtime-ui"}).events {
        if event.message.contains("`" + surface + "`") { count += 1; }
    }
    count
}

fn broken(tick) {
    report_verdict([
        t_true(names("runtime-ui-template-invalid", "diag-template", "ui/broken.html"),
            "a template parse error names its surface and template"),
        t_true(names("runtime-ui-stylesheet-invalid", "diag-stylesheet", "ui/broken.css"),
            "a stylesheet parse error names its surface and stylesheet"),
        t_true(names("runtime-ui-value-dropped", "diag-dropped", "ui/runtime_surfaces.json"),
            "a dropped bound value names its surface and manifest"),
        t_true(names("runtime-ui-surface-unbound", "diag-unbound", "ui/runtime_surfaces.json"),
            "a surface nothing publishes names its surface and manifest"),
        t_true(ui_finding_count() == 4, "each broken surface gives exactly one diagnostic"),
        t_true(raised("diag-template") == 1 && raised("diag-stylesheet") == 1
            && raised("diag-unbound") == 1,
            "each broken file or binding is raised once in Recent Events"),
        t_true(raised("diag-dropped") == 1,
            "a dropped value is raised once, not again for every new value"),
        t_true(clock_snapshot().sim_tick > tick, "the simulation keeps advancing while panels are broken"),
        t_true(query("GetReadiness").faulted == false, "a broken optional panel does not fault the app"),
    ], "RUNTIME UI DIAGNOSTICS BROKEN", "RUNTIME_UI_DIAGNOSTICS_BROKEN");
}

fn policy_failed() {
    let finding = ui_finding("runtime-ui-policy-failed", "camera-status");
    report_verdict([
        t_true(finding != () && finding.message.contains("runtime_surfaces.json"),
            "a failed projection policy names its surface and manifest"),
        t_true(finding != () && finding.message.contains("must return"),
            "the policy diagnostic carries the owner's rejection"),
    ], "RUNTIME UI DIAGNOSTICS POLICY", "RUNTIME_UI_DIAGNOSTICS_POLICY");
}

fn verdict_recorded(title) {
    for event in query("ReadRecentEvents", #{source: "script"}).events {
        if event.message == title + ": PASS" { return true; }
    }
    false
}

fn repaired() {
    report_verdict([
        t_true(ui_finding_count() == 0, "repaired files and policy withdraw every diagnostic"),
        t_true(verdict_recorded("RUNTIME UI DIAGNOSTICS BROKEN"),
            "an earlier verdict is recorded in Recent Events"),
    ], "RUNTIME UI DIAGNOSTICS REPAIRED", "RUNTIME_UI_DIAGNOSTICS_REPAIRED");
}
