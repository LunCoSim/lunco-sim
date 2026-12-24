// Negative case of `workbench_html_panel`: the Twin declares an HTML panel
// under the id of the compiled Signals panel. Its manifest must be refused with a
// presentation fault that names the id, and the compiled panel must keep its
// place.
const TEST_KIND = "editor";
const TIMEOUT_ANSWERS = 1200;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["GetReadiness", "InspectWorkbench"], required_inputs: [] }
}

fn on_start(me, ctx) {
    this.waited = 0;
    this.done = false;
}

fn on_tick(me, ctx) {
    if this.done { return; }
    let bench = this.window_query("bench", "InspectWorkbench", #{});
    if bench == () { return; }
    this.waited += 1;
    let fault = query("GetReadiness").presentation_fault;
    if (fault == () || bench.preparing) && this.waited < TIMEOUT_ANSWERS { return; }
    this.done = true;
    let signals = bench.panels.filter(|panel| panel.id == "telemetry_browser");
    report_verdict([
        t_true(fault != () && fault.kind == "runtime-ui-manifest-invalid" && fault.detail.contains("`telemetry_browser`"),
            "the taken id is refused by name: " + fault),
        t_true(signals.len() == 1 && signals[0].title != "My signals", "the compiled panel keeps its id: " + signals),
        t_true(!bench.preparing, "a refused manifest does not hold the workbench"),
    ], "WORKBENCH HTML PANEL INVALID", "WORKBENCH_HTML_PANEL_INVALID");
}
